//! Forward transparency with two execution modes:
//! - globally sorted back-to-front when any Replace/refraction layer exists;
//! - weighted blended OIT when the frame contains only Alpha/Additive glass.
//!
//! The scene-color pyramid is sampled read-only by each draw. In sorted mode
//! it is refreshed BETWEEN draws from the already-composited transparency HDR
//! when the next layer is refractive. OIT remains a separate fast path for
//! screen-independent Alpha/Additive surfaces. Both resolve into fogged
//! before TAA and keep OpaqueDepth read-only.

use crate::debug_view::DebugView;
use crate::resources;
#[path = "forward_hdr_mips.rs"]
pub(crate) mod hdr_mips;
#[path = "hybrid_refraction.rs"]
mod hybrid;
use crate::stage::FrameContext;
use hybrid::DrawGate;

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
    let stamp = ctx.gpu_stamp("scene color copy");
    // Level zero is also the immutable seed for transparency and the diagnostic view.
    let rt = &ctx.resources.rt;
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene color copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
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

    if !ctx.resources.oit_hdr_mips.defer {
        // A single query pair per chain covers all individual downsample passes.
        let scene = (!ctx.resources.scene_color_mip_groups().is_empty())
            .then(|| ctx.gpu_stamp("scene color mips"))
            .flatten();
        let gi = (!ctx.resources.gi_applied_mip_groups().is_empty())
            .then(|| ctx.gpu_stamp("gi applied mips"))
            .flatten();
        build_hdr_mips(ctx.encoder, ctx.resources, [scene, gi]);
    }
    let rt = &ctx.resources.rt;
    if ctx.snapshot.debug_view == DebugView::RefractionSource {
        if let Some(debug) = &rt.transparency_debug {
            debug.capture(ctx.encoder, rt, DebugView::RefractionSource, false);
        }
    }
}

pub(crate) fn build_hdr_mips(
    encoder: &mut wgpu::CommandEncoder,
    res: &resources::FrameResources,
    stamps: [Option<wgpu::RenderPassTimestampWrites<'_>>; 2],
) {
    let rt = &res.rt;
    let chains = [
        (&rt.scene_color_mips, res.scene_color_mip_groups()),
        (&rt.gi_applied_mips, res.gi_applied_mip_groups()),
    ];
    for ((views, groups), stamp) in chains.into_iter().zip(stamps) {
        for (l, group) in groups.iter().enumerate() {
            let timestamp_writes = stamp.as_ref().and_then(|stamp| {
                (l == 0 || l + 1 == groups.len()).then_some(wgpu::RenderPassTimestampWrites {
                    query_set: stamp.query_set,
                    beginning_of_pass_write_index: stamp
                        .beginning_of_pass_write_index
                        .filter(|_| l == 0),
                    end_of_pass_write_index: stamp
                        .end_of_pass_write_index
                        .filter(|_| l + 1 == groups.len()),
                })
            });
            let mut down = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
                timestamp_writes,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            down.set_pipeline(&res.mip_blit_pipeline);
            down.set_bind_group(0, res.frame_group(), &[]);
            down.set_bind_group(1, group, &[]);
            down.draw(0..3, 0..1);
        }
    }
}

/// Seed the transparent HDR layer and execute weighted blended OIT when
/// applicable. In sorted mode the draws belong to run_refraction, which
/// owns all layered copies and preserves global mixed-material ordering.
pub fn run_transparent(ctx: &mut FrameContext) {
    // Clear on *every* frame, including when the last transparent object
    // disappears. TAA samples coverage even over sky and must never see
    // stale velocity from an earlier frame.
    reset_transparent_motion(ctx);
    if let Some(debug) = &ctx.resources.rt.transparency_debug {
        debug.clear_delta(ctx.encoder);
    }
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

    // Velocity layers were cleared before the empty-scene early return;
    // their alpha-over resolve follows all transparent color passes.
    if ctx.resources.frame_transparency_oit {
        draw_weighted_oit(ctx);
        // OIT is only enabled for screen-independent alpha/additive graphs;
        // the deterministic per-instance stream supplies their motion.
        let count = ctx.resources.glass_graph_draws().len();
        accumulate_transparent_motion(ctx, 0..count, DrawGate::Direct, false);
        ctx.note_pass("weighted blended OIT alpha/additive");
    } else {
        // Sorting is executed by forward_refraction. Keep Alpha/Additive in
        // the SAME back-to-front stream as Replace/refraction; drawing them
        // here would prevent later glass layers from seeing their color.
        clear_oit_targets(ctx);
        ctx.note_pass("sorted transparency HDR seed");
    }
}

/// In sorted mode, every refractive layer sees the already-composited layers
/// behind it. The scene-color mip chain is refreshed between draw passes,
/// never while it is simultaneously bound as a render attachment. Pure
/// Alpha/Additive OIT needs no layered refraction and skips this stage.
pub fn run_refraction(ctx: &mut FrameContext) {
    if !transparent_enabled(ctx) || ctx.resources.frame_transparency_oit {
        ctx.note_skip("нет sorted/layered refraction");
        return;
    }
    if ctx.resources.hybrid.active {
        hybrid::run(ctx);
    } else {
        draw_sorted_layered(ctx, DrawGate::Direct);
        if ctx.resources.hybrid.reason.is_some() {
            ctx.note_pass("Sorted fallback (see Transparency status)");
        } else {
            ctx.note_pass("global sorted transparency + layered refraction");
        }
    }
}

/// Publish sorted/OIT transparent color into fogged and resolve transparent
/// deformation motion vectors before TAA.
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
    publish_transparent_motion(ctx);
    let rt = &ctx.resources.rt;
    let mode = ctx.snapshot.debug_view;
    if let Some(debug) = &rt.transparency_debug {
        if mode == DebugView::TransparencyPath && ctx.resources.hybrid.active {
            debug.capture_gpu_path(
                ctx.encoder,
                rt,
                ctx.resources.hybrid.buffer.as_ref().unwrap(),
            );
        } else if !matches!(
            mode,
            DebugView::RefractionSource | DebugView::TransparentDepthOrder
        ) {
            debug.capture(ctx.encoder, rt, mode, ctx.resources.frame_transparency_oit);
        }
    }
    ctx.note_pass("transparent HDR + OIT + weighted MV resolve");
}

/// Accumulate **all** transparent materials into one alpha-over velocity
/// layer before TAA. This is separate from the HDR/OIT color attachments:
/// OIT may be order-independent in color while velocity needs a deterministic
/// nearest-visible weighting. The existing per-instance depth sort is used
/// for both the refractive and OIT paths; opaque depth remains read-only.
///
/// Deformables use the solver-published previous vertex buffer and the exact
/// Glass Shader Graph fragment alpha/discard, rather than a second overlay
/// that would lose ordering against rigid glass. Topology resets emit zero
/// motion for the affected mesh for that frame.
fn reset_transparent_motion(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    {
        let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("transparent velocity clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.transparent_motion.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
}

/// Must execute immediately after the matching transparent HDR draws, before
/// any layered scene-color snapshot changes. Shader Graph alpha/discard may
/// depend on those already-composited HDR layers.
fn accumulate_transparent_motion(
    ctx: &mut FrameContext,
    range: std::ops::Range<usize>,
    gate: DrawGate,
    writable_depth: bool,
) {
    let rt = &ctx.resources.rt;
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("transparent motion over current scene-color layers"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.transparent_motion.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: if writable_depth {
                    &rt.glass_forward_depth
                        .as_ref()
                        .expect("motion depth")
                        .motion
                } else {
                    &rt.depth
                },
                depth_ops: writable_depth.then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);

        for idx in range {
            let gd = ctx.resources.glass_graph_draws()[idx];
            debug_assert_eq!(gd.count, 1, "transparent motion must be per-instance");
            let mesh = crate::mesh::MeshId(gd.mesh);
            // Tessellation may replace the vertex topology; its LOD0 raster
            // stream cannot safely index the untessellated history buffer.
            let previous = if gd.lod == 0 && ctx.resources.tess_state(mesh).is_none() {
                ctx.resources.deformable_gpu.previous_positions(mesh)
            } else {
                None
            };
            let reset = previous.is_some()
                && ctx
                    .resources
                    .deformable_gpu
                    .vertex_composition_state(mesh)
                    .is_some_and(|(_, reset)| reset);

            let is_default = gd.pbr_cull().is_some();
            let variant = (!is_default).then(|| ctx.resources.surface_variant(gd.variant));
            let live_sg = variant.is_some_and(|v| v.error.is_none() && v.glass_motion.is_some());
            let pipeline = if live_sg {
                let v = variant.expect("live glass material variant");
                match (previous.is_some(), reset) {
                    (false, _) => v.glass_motion.as_ref(),
                    (true, false) => v.glass_deform_motion.as_ref(),
                    (true, true) => v.glass_deform_motion_reset.as_ref(),
                }
                .expect("live glass variant has all motion pipelines")
            } else {
                match (previous.is_some(), reset) {
                    (false, _) => &ctx.resources.glass_motion_pipeline,
                    (true, false) => &ctx.resources.glass_deform_motion_pipeline,
                    (true, true) => &ctx.resources.glass_deform_motion_reset_pipeline,
                }
            };
            pass.set_pipeline(pipeline);
            bind_graph_geometry(&mut pass, ctx.resources, &gd);
            if let Some(previous) = previous {
                pass.set_vertex_buffer(1, previous.slice(..));
            }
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
            gate.draw_mesh(&mut pass, ctx.resources, &gd, idx, false);
        }
    }
}

/// Publish the fully accumulated transparent velocity only once, immediately
/// before TAA. No velocity write is performed in the color/refraction stages.
fn publish_transparent_motion(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    // The accumulation stores premultiplied motion in XY and union coverage
    // in A. The existing fullscreen resolve divides by coverage and blends
    // it over the original opaque RG16F velocity in the uncovered fraction.
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glass + deformable transparent velocity resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&rt.transparent_motion.resolve_pipeline);
        pass.set_bind_group(0, &rt.transparent_motion.group, &[]);
        pass.draw(0..3, 0..1);
    }
    ctx.note_pass("all transparent material velocity accumulated before TAA");
}

fn clear_oit_targets(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    let pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("clear weighted OIT"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_accum,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_reveal,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_additive,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    drop(pass);
}

fn draw_weighted_oit(ctx: &mut FrameContext) {
    let stamp = ctx.gpu_stamp("weighted OIT");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("weighted blended OIT"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_accum,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_reveal,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.oit_additive,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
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

    for gd in ctx.resources.glass_graph_draws().iter().copied() {
        if gd.pbr_cull().is_some() {
            continue;
        }
        let variant = ctx.resources.surface_variant(gd.variant);
        let Some(pipeline) = variant
            .glass_oit
            .as_ref()
            .filter(|_| variant.error.is_none() && variant.glass_blended)
        else {
            continue;
        };
        pass.set_pipeline(&pipeline.pipeline);
        bind_graph_geometry(&mut pass, ctx.resources, &gd);
        pass.set_bind_group(
            1,
            ctx.resources.glass_sg(),
            &[
                ctx.resources.camera_graph_offset(gd.byte_offset, false),
                gd.params_offset,
            ],
        );
        ctx.resources.draw_camera_graph(&mut pass, &gd, false);
    }
}

/// Group consecutive non-refractive draws into a single render pass.
/// A refractive draw must be isolated so the preceding attachment can be
/// copied into the shader-readable scene-color texture before it executes.
/// Each range retains the original global back-to-front instance ordering.
fn sorted_layer_batches(refractive: &[bool]) -> Vec<(std::ops::Range<usize>, bool)> {
    let mut batches = Vec::new();
    let mut index = 0;
    while index < refractive.len() {
        let start = index;
        if refractive[index] {
            index += 1;
            batches.push((start..index, start > 0));
        } else {
            while index < refractive.len() && !refractive[index] {
                index += 1;
            }
            batches.push((start..index, false));
        }
    }
    batches
}

/// Copy all previously composited transparent color into the next layer's
/// immutable-for-this-draw sampling texture. The mip chain is regenerated
/// so rough screen probes see the same layered background as mip level zero.
/// This must only run BETWEEN render passes (never while sampling a writable
/// attachment). Both images have the same internal size and HDR format.
fn snapshot_previous_transparent_layers(ctx: &mut FrameContext, gate: DrawGate) {
    let rt = &ctx.resources.rt;
    let gated = gate.bank().map(|bank| {
        (
            rt.hybrid_snapshot
                .as_ref()
                .expect("hybrid snapshot prepared"),
            bank,
        )
    });
    if let Some((copy, bank)) = gated {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("conditional HDR layer snapshot"),
            color_attachments: &[Some(hybrid::load_color(&rt.scene_color_mips[0]))],
            ..Default::default()
        });
        pass.set_pipeline(&copy.copy_pipeline);
        pass.set_bind_group(0, &copy.copy_group, &[]);
        pass.draw(0..3, bank..bank + 1);
    } else {
        ctx.encoder.copy_texture_to_texture(
            rt.transparency_color_tex.as_image_copy(),
            rt.scene_color_tex.as_image_copy(),
            wgpu::Extent3d {
                width: rt.size.0.max(1),
                height: rt.size.1.max(1),
                depth_or_array_layers: 1,
            },
        );
    }
    for (level, group) in ctx.resources.scene_color_mip_groups().iter().enumerate() {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("layered refraction scene-color mip"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.scene_color_mips[level + 1],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if gated.is_some() {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                    },
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some((copy, bank)) = gated {
            pass.set_pipeline(&copy.mip_pipeline);
            pass.set_bind_group(0, &copy.mip_groups[level], &[]);
            pass.draw(0..3, bank..bank + 1);
        } else {
            pass.set_pipeline(&ctx.resources.mip_blit_pipeline);
            pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
            pass.set_bind_group(1, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn draw_sorted_layered(ctx: &mut FrameContext, gate: DrawGate) {
    let writable_depth =
        matches!(gate, DrawGate::Direct) && ctx.resources.rt.glass_forward_depth.is_some();
    if writable_depth {
        let rt = &ctx.resources.rt;
        let depth = rt
            .glass_forward_depth
            .as_ref()
            .expect("opt-in Sorted depth");
        // Both depth streams start from identical immutable opaque depth.
        // Each stream replays the same ordered state and fragment discard;
        // the motion pass never observes a partially modified color depth.
        for target in [&depth.color_tex, &depth.motion_tex] {
            ctx.encoder.copy_texture_to_texture(
                rt.depth_tex.as_image_copy(),
                target.as_image_copy(),
                wgpu::Extent3d {
                    width: rt.size.0.max(1),
                    height: rt.size.1.max(1),
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    // Replace and default PBR glass are always refractive. Glass Shader
    // Graphs that sample screen color deliberately have no OIT pipeline;
    // their Alpha/Additive variants are refractive here as well. A malformed
    // variant safely falls back to default glass.
    let refractive: Vec<bool> = ctx
        .resources
        .glass_graph_draws()
        .iter()
        .map(|gd| hybrid::is_refractive(ctx.resources, gd))
        .collect();
    let batches = if writable_depth {
        refractive
            .iter()
            .enumerate()
            .map(|(i, refractive)| (i..i + 1, i != 0 && *refractive))
            .collect()
    } else {
        sorted_layer_batches(&refractive)
    };
    for (range, needs_snapshot) in batches {
        if needs_snapshot {
            snapshot_previous_transparent_layers(ctx, gate);
        }
        draw_globally_sorted(ctx, range.clone(), gate, writable_depth);
        if ctx.snapshot.debug_view == DebugView::RefractionChange && refractive[range.start] {
            if let Some(debug) = &ctx.resources.rt.transparency_debug {
                debug.add_layer(ctx.encoder, gate.args(ctx.resources));
            }
        }
        // Re-evaluate the exact SG alpha/discard with this layer's HDR snapshot,
        // before refraction refreshes scene_color for the next draw.
        accumulate_transparent_motion(ctx, range, gate, writable_depth);
    }
}

fn draw_globally_sorted(
    ctx: &mut FrameContext,
    range: std::ops::Range<usize>,
    gate: DrawGate,
    writable_depth: bool,
) {
    let stamp = ctx.gpu_stamp("global transparent sort");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("global transparent back-to-front"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.transparency_color,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: if writable_depth {
                &rt.glass_forward_depth.as_ref().expect("color depth").color
            } else {
                &rt.depth
            },
            depth_ops: writable_depth.then_some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);

    for idx in range {
        let gd = ctx.resources.glass_graph_draws()[idx];
        debug_assert_eq!(gd.count, 1, "sorted transparency must be per-instance");
        let default_material = gd.pbr_cull().is_some();
        let variant = (!default_material).then(|| ctx.resources.surface_variant(gd.variant));
        let pipeline = match variant {
            Some(v) => v
                .glass
                .as_ref()
                .filter(|_| v.error.is_none())
                .unwrap_or(&ctx.resources.glass_pipeline),
            None => &ctx.resources.glass_pipeline,
        };
        pass.set_pipeline(pipeline);
        bind_graph_geometry(&mut pass, ctx.resources, &gd);

        let live_sg = variant.is_some_and(|v| v.error.is_none() && v.glass.is_some());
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
        // The overflow path uses the original vertex and fragment pipelines exactly.
        gate.draw_mesh(&mut pass, ctx.resources, &gd, idx, false);
    }
}

#[cfg(test)]
mod tests {
    use super::sorted_layer_batches;

    #[test]
    fn layered_refraction_preserves_sorted_interleaving_and_captures() {
        // Alpha/Additive are batched, each refractive layer is isolated,
        // and no copy is needed before the very first layer.
        assert_eq!(
            sorted_layer_batches(&[false, false, true, true, false, false, true]),
            vec![
                (0..2, false),
                (2..3, true),
                (3..4, true),
                (4..6, false),
                (6..7, true)
            ]
        );
        assert_eq!(sorted_layer_batches(&[true]), vec![(0..1, false)]);
        assert_eq!(
            sorted_layer_batches(&[true, true]),
            vec![(0..1, false), (1..2, true)]
        );
        assert_eq!(
            sorted_layer_batches(&[false, false, false]),
            vec![(0..3, false)]
        );
        assert!(sorted_layer_batches(&[]).is_empty());
    }
}

fn bind_graph_geometry<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    frame: &'a crate::resources::FrameResources,
    gd: &resources::GraphDraw,
) {
    let gpu = frame.mesh(crate::mesh::MeshId(gd.mesh));
    let tess = (gd.lod == 0)
        .then(|| frame.tess_state(crate::mesh::MeshId(gd.mesh)))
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
}
