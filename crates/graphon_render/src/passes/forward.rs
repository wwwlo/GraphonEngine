//! Four-stage Forward Transparency contract:
//! - `forward_scene_color_pyramid`: immutable mipmapped HDR background;
//! - `forward_transparent`: ordinary SG Alpha/Additive into an offscreen HDR;
//! - `forward_refraction`: glass Replace/default from that same frozen grab;
//! - `forward_transparency_resolve`: completed HDR into fogged + weighted MV.
//!
//! Transparent color stages only read OpaqueDepth, never write it. Multi-layer
//! OIT/global sort remains separate from this structural decomposition.
//! PathTrace and frames without transparent instances skip both stages.

use crate::debug_view::DebugView;
use crate::resources::{self, CullRegion};
use crate::stage::FrameContext;

/// Transparent geometry can only originate in the snapshot's transparent
/// region; shader-graph and submesh draw buckets are derived from these same
/// instances. Do not copy/mipmap HDR on the common opaque-only path.
pub(super) fn transparent_enabled(ctx: &FrameContext) -> bool {
    ctx.snapshot.debug_view != DebugView::PathTrace
        && ctx.snapshot.glass_enabled
        && ctx
            .snapshot
            .instances
            .iter()
            .any(|instance| instance.transparent)
}

/// Capture the fogged background and generate mipmaps used by transparent
/// refraction and rough screen-space reflection. No transparent drawing here;
/// this stage has a distinct producer/consumer edge in the render graph.
pub fn prepare_scene_color(ctx: &mut FrameContext) {
    if !transparent_enabled(ctx) {
        ctx.note_skip("PathTrace, стекло выключено или нет прозрачной геометрии");
        return;
    }
    // 1) Копия сцены (fogged уже готов) — вход сэмплирования стекла.
    // Метки мип-копий идут без таймстампов: только сводка стадии.
    let stamp = ctx.gpu_stamp("scene color copy");
    ctx.note_pass("scene color mips");
    ctx.note_pass("gi applied mips");
    let rt = &ctx.resources.rt;
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene color copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                // attachment — строго single-mip вью: базовое rt.scene_color
                // несёт всю цепочку (сэмплинг с LOD пробами стекла).
                view: &rt.scene_color_mips[0],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        copy.set_pipeline(&ctx.resources.scene_color_copy_pipeline);
        copy.set_bind_group(0, ctx.resources.frame_group(), &[]);
        copy.set_bind_group(1, ctx.resources.scene_color_copy_group(), &[]);
        copy.draw(0..3, 0..1);
    }

    // 1b) Мип-цепочки scene_color/gi_applied — LOD-размытие графовых проб
    // по roughness (нода ScreenProbe): блит уровня l → l+1, билиней с
    // тексельных центров = box 2×2. gi_applied к этому моменту дописан
    // (gi_apply + частицы — обе стадии до стекла).
    for (views, groups) in [
        (&rt.scene_color_mips, ctx.resources.scene_color_mip_groups()),
        (&rt.gi_applied_mips, ctx.resources.gi_applied_mip_groups()),
    ] {
        for (l, group) in groups.iter().enumerate() {
            let mut down = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mip downsample"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &views[l + 1],
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            down.set_pipeline(&ctx.resources.mip_blit_pipeline);
            down.set_bind_group(0, ctx.resources.frame_group(), &[]);
            down.set_bind_group(1, group, &[]);
            down.draw(0..3, 0..1);
        }
    }
}

/// Initialize the offscreen transparent HDR layer and blend non-refractive
/// Alpha/Additive Shader Graph materials over the frozen scene background.
pub fn run_transparent(ctx: &mut FrameContext) {
    if !transparent_enabled(ctx) {
        ctx.note_skip("нет прозрачной геометрии");
        return;
    }
    let rt = &ctx.resources.rt;
    ctx.encoder.copy_texture_to_texture(
        rt.scene_color_tex.as_image_copy(),
        rt.transparency_color_tex.as_image_copy(),
        wgpu::Extent3d {
            width: rt.size.0.max(1),
            height: rt.size.1.max(1),
            depth_or_array_layers: 1,
        },
    );
    draw_phase(ctx, false);
}

/// Refraction and opaque-replacement glass run after ordinary alpha and
/// sample only the immutable scene-color/indirect mips, never their target.
pub fn run_refraction(ctx: &mut FrameContext) {
    if !transparent_enabled(ctx) {
        ctx.note_skip("нет стекольной геометрии");
        return;
    }
    draw_phase(ctx, true);
}

/// Publish the completed transparent HDR layer and resolve weighted motion
/// vectors once. No material/geometry draw happens in this final stage.
pub fn run_resolve(ctx: &mut FrameContext) {
    if !transparent_enabled(ctx) {
        ctx.note_skip("нет прозрачной геометрии");
        return;
    }
    let stamp = ctx.gpu_stamp("transparency resolve");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("forward transparency HDR resolve"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&rt.transparency_resolve_pipeline);
    pass.set_bind_group(0, &rt.transparency_resolve_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    crate::deformable_gpu::draw_transparent_motion(ctx);
    ctx.note_pass("transparent HDR + weighted MV resolve");
}

/// Draw a single color phase into the offscreen transparency target. The
/// captured opaque HDR background stays immutable while glass samples it.
fn draw_phase(ctx: &mut FrameContext, refraction: bool) {
    if !transparent_enabled(ctx) {
        ctx.note_skip("PathTrace, стекло выключено или нет прозрачной геометрии");
        return;
    }
    // 2) Стекло по trans-спискам куллинга (indirect на меш).
    let stamp = ctx.gpu_stamp(if refraction {
        "glass refraction"
    } else {
        "transparent alpha"
    });
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("transparent color phase"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.transparency_color,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Read-only depth (depth_ops: None + depth_write_enabled=false в
        // пайплайне): шейдер сэмплирует глубину (screen_probe), поэтому
        // VIEW-usage совместим с attachment-ом.
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.glass_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    if refraction {
        // Built-in, GPU-driven glass has dielectric refraction by default.
        for m in 0..ctx.snapshot.meshes.len() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
            // Тесселяция (v2): слот 0 тесс-меша — effective-буферы активной
            // стадии (trans-аргументы уже тессельные); уровни 1.. — база.
            let tess = ctx.resources.tess_state(crate::mesh::MeshId(m as u32));
            // Слоты (меш, уровень) (49d): уровни сверх lod_count пустые.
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
                        pass.set_index_buffer(
                            gpu.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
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
    }
    // Шейдер-графы стекла (SG3) и прозрачные секции (41c): инстансы,
    // которые кулл пропустил (из trans-списков) — рисуем по CPU-спискам;
    // SG — вариантом графа, секции с дефолтным PBR — glass-пайплайном;
    // обе рисуют только свой диапазон индексов, ошибка компиляции —
    // дефолтный glass-пайплайн.
    for gd in ctx.resources.glass_graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let default_section = gd.variant == resources::DEFAULT_PIPELINE_VARIANT;
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let v = variant.as_ref();
        // Alpha/Additive graphs participate in ordinary transparency.
        // Replace graphs and default material sections use refraction.
        // Preserve the graph's own blend mode and vertex program unchanged.
        let blended = v.is_some_and(|v| v.glass_blended);
        if blended == refraction {
            continue;
        }
        let pipeline = if default_section {
            &ctx.resources.glass_pipeline
        } else {
            let v = v.expect("у не-секционного бакета есть вариант");
            match &v.glass {
                Some(p) if v.error.is_none() => p,
                _ => &ctx.resources.glass_pipeline,
            }
        };
        pass.set_pipeline(pipeline);
        // Тесселяция: уровень 0 тесс-меша — effective-буферы (диапазон
        // GraphDraw масштабирован под них), прочее — базовая геометрия.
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
        // SG8: живой вариант — SG-группа со страницей параметров; фолбэк и
        // секции 41c — дефолтная glass-группа (лейауты разные).
        let live_sg = !default_section
            && v.expect("вариант есть").error.is_none()
            && v.expect("вариант есть").glass.is_some();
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
        // Диапазон (секция, уровень) посчитан в GraphDraw (49e).
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }
    drop(pass);
    ctx.note_pass(if refraction {
        "glass refractive layers"
    } else {
        "glass alpha/additive layers"
    });
}
