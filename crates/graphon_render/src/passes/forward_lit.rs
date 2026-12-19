//! Opaque Forward base. The GBuffer fill has already written depth and
//! material metadata; this pass shades the same visible surface into the
//! shared HDR light_buffer after deferred_light/sky and before indirect/SSR/GI.
//! SSR sees the actual forward color as an emitter/reflector, while GI Apply
//! resolves indirect and reflection-probe contributions without a mandatory
//! second Forward geometry draw.
//!
//! Depth is read-only LessEqual to match the fill surface. The pass is
//! disabled in material-override diagnostics and PathTrace.
use crate::resources::CullRegion;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == crate::debug_view::DebugView::PathTrace {
        ctx.note_skip("PathTrace");
        return;
    }
    if super::gbuffer::override_mode(ctx.snapshot.debug_view.mode()) {
        ctx.note_skip("material override");
        return;
    }
    // Гейт пустого прохода (Э3 v2): нет forward-инстансов — нет ни
    // GPU-списков региона Forward, ни CPU-бакетов forward_graph_draws;
    // без гейта каждый кадр N×LOD пустых indirect-дро.
    if !ctx.snapshot.has_forward {
        ctx.note_skip("нет forward-инстансов");
        return;
    }
    let stamp = ctx.gpu_stamp("forward lit");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("forward lit"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            // Shared HDR opaque radiance: SSR and GI sample this later.
            view: &rt.light_buffer,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Read-only глубина (write=false, ops: None — сэмплировать шейдер не
        // должен, поэтому VIEW-usage не обязателен): пиксели forward-объектов
        // проходят тест LessEqual ровно там, где их заливка записала глубину.
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.fwd_light_group(parity), &[]);
    // Mesh blend: копия prepass-глубины (группа 3 дефолтных forward_lit-
    // пайплайнов, fs_forward сэмплирует её для depth-fade). SG-варианты
    // переключают группу 3 на текущие диагностические ресурсы VGSF.
    pass.set_bind_group(3, ctx.resources.fade_group(), &[]);
    // GPU-driven: the CPU only removes slots with no allocated membership.
    for m in 0..ctx.snapshot.meshes.len() {
        let mesh_id = crate::mesh::MeshId(m as u32);
        let mut lods = super::gbuffer::canonical_draw_lods(
            &ctx.resources,
            m,
            ctx.snapshot.meshes.asset(mesh_id).lod_count(),
            CullRegion::Forward,
        )
        .peekable();
        if lods.peek().is_none() {
            continue;
        }
        let gpu = ctx.resources.mesh(mesh_id);
        let tess = ctx.resources.tess_state(mesh_id);
        let (geometry, _) = ctx.resources.geometry(m, 0);
        match &gpu.skin_buffer {
            Some(skin) => {
                pass.set_pipeline(&ctx.resources.forward_lit_skinned_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            None => {
                pass.set_pipeline(&ctx.resources.forward_lit_pipeline);
            }
        }
        for l in lods {
            if gpu.skin_buffer.is_none() {
                set_mesh_buffers(&mut pass, gpu, tess, l);
            }
            pass.set_bind_group(2, geometry, &[ctx.resources.forward_geometry_offset(m, l)]);
            pass.draw_indexed_indirect(
                ctx.resources.cull_buffer(),
                ctx.resources
                    .indirect_args_offset(m, l, CullRegion::Forward),
            );
        }
    }

    // SG/секции непрозрачного forward (CPU-бакеты forward_graph_draws):
    // shading во фрагменте графа (lit-пайплайны варианта); битый вариант —
    // дефолтный forward_lit (объект виден дефолтным материалом).
    for gd in ctx.resources.forward_graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let (geometry, _) = ctx.resources.geometry(0, 0);
        let default_section = gd.variant == crate::resources::DEFAULT_PIPELINE_VARIANT;
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let pipes = variant.and_then(|v| v.forward.as_ref());
        let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
            match pipes {
                Some(p) => (&p.lit, &p.lit_skinned),
                None => (
                    &ctx.resources.forward_lit_pipeline,
                    &ctx.resources.forward_lit_skinned_pipeline,
                ),
            };
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(pipeline_skinned);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(pipeline);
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
            (None, None) => {
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        // Графовые ресурсы варианта — на geometry_sg (group 2 пайплайна
        // forward-пути); дефолтный forward_lit тоже собран на
        // [frame, fwd_light, geometry] — geometry под номером 2 у обоих
        // (bgl_geometry ≡ bgl_geometry_sg на биндингах 0..2).
        let live_sg = !default_section && pipes.is_some();
        if live_sg {
            pass.set_bind_group(3, rt.forward_vgsf_group(parity, true), &[]);
            pass.set_bind_group(
                2,
                ctx.resources.geometry_sg(),
                &[
                    ctx.resources.camera_graph_offset(gd.byte_offset, false),
                    gd.params_offset,
                ],
            );
        } else {
            pass.set_bind_group(3, ctx.resources.fade_group(), &[]);
            pass.set_bind_group(
                2,
                geometry,
                &[ctx.resources.camera_graph_offset(gd.byte_offset, false)],
            );
        }
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }
}

/// Late geometry resolve for Forward Shader Graphs that sample current-frame
/// GI/SSR. Only these rare variants are redrawn; ordinary Forward opaque
/// surfaces use the fullscreen GI/SSR resolve with no additional geometry.
pub fn run_resolve(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == crate::debug_view::DebugView::PathTrace
        || super::gbuffer::override_mode(ctx.snapshot.debug_view.mode())
        || !ctx.snapshot.has_forward
    {
        ctx.note_skip("no Forward late shading");
        return;
    }
    let needed = ctx.resources.forward_graph_draws().iter().any(|gd| {
        gd.variant != crate::resources::DEFAULT_PIPELINE_VARIANT
            && ctx
                .resources
                .surface_variant(gd.variant)
                .forward
                .as_ref()
                .and_then(|pipes| pipes.late.as_ref())
                .is_some()
    });
    if !needed {
        ctx.note_skip("no screen-dependent Forward graphs");
        return;
    }

    let stamp = ctx.gpu_stamp("forward opaque resolve");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("forward opaque resolve"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied_mips[0],
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.fwd_light_group(parity), &[]);
    pass.set_bind_group(3, ctx.resources.sg_screen_indirect_group(parity), &[]);
    for gd in ctx.resources.forward_graph_draws() {
        if gd.variant == crate::resources::DEFAULT_PIPELINE_VARIANT {
            continue;
        }
        let Some(late) = ctx
            .resources
            .surface_variant(gd.variant)
            .forward
            .as_ref()
            .and_then(|pipes| pipes.late.as_ref())
        else {
            continue;
        };
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(&late.pipe_skinned);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(&late.pipe);
                let (vb, ib) = if st.stage2_active {
                    (
                        st.vertex_buffer2.as_ref().expect("stage2 active vertex"),
                        st.index_buffer2.as_ref().expect("stage2 active index"),
                    )
                } else {
                    (&st.vertex_buffer, &st.index_buffer)
                };
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, None) => {
                pass.set_pipeline(&late.pipe);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        pass.set_bind_group(
            2,
            ctx.resources.geometry_sg(),
            &[
                ctx.resources.camera_graph_offset(gd.byte_offset, false),
                gd.params_offset,
            ],
        );
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }
}
/// Установка vertex/index-буферов слота (общая логика с gbuffer-пассом;
/// дубль set_mesh_buffers в passes/gbuffer.rs — вынести в общее место при
/// третьем потребителе).
fn set_mesh_buffers<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    gpu: &'a crate::mesh::GpuMesh,
    tess: Option<&'a crate::resources::TessGpuState>,
    l: usize,
) {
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
}
