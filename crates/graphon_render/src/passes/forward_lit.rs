//! Opaque Forward base. The GBuffer fill has already written depth and
//! material metadata; this pass shades the same visible surface into the
//! shared HDR light_buffer after deferred_light/sky and before indirect/SSR/GI.
//! SSR sees the actual forward color as an emitter/reflector, while GI Apply
//! resolves indirect and reflection-probe contributions without a mandatory
//! second Forward geometry draw.
//!
//! Depth is read-only. General draws use LessEqual; a verified generated
//! Surface can use Equal when its current-frame Fill depth is still valid.
//! The pass is disabled in material-override diagnostics and PathTrace.
use crate::resources::CullRegion;
use crate::stage::FrameContext;

/// Only engine-generated expressions whose inputs agree between Fill and
/// lit are certified. Nonliteral socket defaults are authored WGSL; a typed
/// graph does not by itself rule out arbitrary resource reads.
pub(crate) fn supports_fill_matched_depth(
    graph: &crate::shader_graph::ShaderGraph,
    state: crate::shader_graph::SgRenderState,
) -> bool {
    use crate::shader_graph::{SgBlend, SgKind, SgNodeKind as Node};

    graph.kind == SgKind::Surface
        && state.zwrite
        && state.blend == SgBlend::Replace
        && graph.subgraphs.is_empty()
        && graph.consts.is_empty()
        && graph.resources.is_empty()
        && graph.imports.is_empty()
        && graph.structs.is_empty()
        && graph.entry.is_empty()
        && !graph
            .name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        && graph.nodes.iter().all(|node| {
            matches!(
                node.kind,
                Node::SurfaceOutput
                    | Node::ConstantTexture { .. }
                    | Node::BakedTexture { .. }
                    | Node::TextureAsset2D { .. }
                    | Node::BakedTextureAsset2D { .. }
                    | Node::SamplerState { .. }
                    | Node::ParamScalar { .. }
                    | Node::Remap
                    | Node::Power
                    | Node::Multiply
            ) || directed_literal_sample(graph, node)
        })
        && graph.nodes.iter().all(|node| {
            node.defaults
                .values()
                .all(|value| value.trim().parse::<f32>().is_ok_and(f32::is_finite))
        })
}

// A newly split literal/sample pair is the same local-only expression as
// the old ConstantTexture. No arbitrary function, resource or property can
// gain the audited Fill/Forward depth shortcut through this check.
fn directed_literal_sample(
    graph: &crate::shader_graph::ShaderGraph,
    node: &crate::shader_graph::SgNode,
) -> bool {
    use crate::shader_graph::SgNodeKind as K;
    if !matches!(node.kind, K::SampleTexture { .. }) {
        return false;
    }
    let Some(pin) = node.kind.texture_asset_input() else {
        return false;
    };
    let mut wires = graph
        .edges
        .iter()
        .filter(|e| e.to_node == node.id && e.to_port == pin as u32);
    let Some(wire) = wires.next() else {
        return false;
    };
    wire.from_port == 0
        && wires.next().is_none()
        && graph.nodes.iter().any(|source| {
            source.id == wire.from_node
                && matches!(
                    source.kind,
                    K::TextureAsset2D { .. } | K::BakedTextureAsset2D { .. }
                )
        })
}

/// Check the actual sorted command ranges and stage skips, not just the
/// default graph. Audited stages may read OpaqueDepth/DepthFade but cannot
/// change either before Forward. A new stage in between fails open.
pub(crate) fn fill_depth_chain_is_intact<'a>(
    stages: impl IntoIterator<Item = (&'a str, bool)>,
    has_material_passes: bool,
) -> bool {
    let mut copied_fade = false;
    let mut filled = false;
    for (stage, scheduled) in stages {
        if !scheduled {
            continue;
        }
        match stage {
            "forward_opaque_base" => return filled,
            "fade_depth_copy" if !filled => copied_fade = true,
            "gbuffer" if !filled && copied_fade => filled = true,
            _ if !filled => {}
            "material_passes_pre_light" if !has_material_passes => {}
            "decals" | "glass_depth" | "composite_depth" | "depth_pyramid" | "debug_wireframe"
            | "debug_overdraw" | "ssao" | "sao" | "shadow_taa" | "env_spec" | "probe_capture"
            | "probe_prefilter" | "deferred_light" | "sky_bake" | "sky" => {}
            _ => return false,
        }
    }
    false
}

// A Forward surface can be evaluated once during Fill only if its final HDR
// color is purely authored: no stock BRDF, screen data, SSS or second phase.
// Unlike a deferred PBR reconstruction, this preserves full material precision.
pub(crate) fn supports_prelit_fill(
    graph: &crate::shader_graph::ShaderGraph,
    state: crate::shader_graph::SgRenderState,
) -> bool {
    use crate::shader_graph::{SgBlend, SgKind, SgNodeKind as N};

    if graph.kind != SgKind::Surface
        || !state.zwrite
        || state.blend != SgBlend::Replace
        || !graph.resources.is_empty()
        || !graph.imports.is_empty()
        || !graph.entry.is_empty()
        || !graph.structs.is_empty()
        || !graph.subgraphs.is_empty()
        || !graph.consts.is_empty()
        || graph
            .name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    let mut outputs = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, N::SurfaceOutput));
    let Some(out) = outputs.next() else {
        return false;
    };
    if outputs.next().is_some() {
        return false;
    }
    let inputs = out.kind.inputs();
    let scalar = |port: u32| -> Option<f32> {
        let input = inputs.get(port as usize)?;
        let mut edges = graph
            .edges
            .iter()
            .filter(|e| e.to_node == out.id && e.to_port == port);
        if let Some(e) = edges.next() {
            if edges.next().is_some() || e.from_port != 0 {
                return None;
            }
            match &graph.nodes.iter().find(|n| n.id == e.from_node)?.kind {
                N::ConstantScalar { value } => Some(*value),
                N::LiteralConstant {
                    value: crate::shader_graph::SgParamValue::Scalar(v),
                } => Some(*v),
                _ => None,
            }
        } else {
            out.defaults
                .get(&input.name)
                .map(String::as_str)
                .unwrap_or(&input.default)
                .trim()
                .parse()
                .ok()
        }
    };
    if !matches!(scalar(5), Some(1.0 | 2.0))
        || scalar(7) != Some(0.0)
        || scalar(8) != Some(0.0)
        || graph
            .edges
            .iter()
            .any(|e| e.to_node == out.id && e.to_port >= 13)
        || inputs
            .iter()
            .skip(13)
            .any(|p| out.defaults.contains_key(&p.name))
    {
        return false;
    }
    graph.nodes.iter().all(|n| {
        // Numeric constructors are safe. Expressions and text-bearing custom
        // functions are not: syntax-valid defaults can read a different binding.
        n.defaults.values().all(|s| is_prelit_literal(s))
            && matches!(
                n.kind,
                N::SurfaceOutput
                    | N::VertexOutput
                    | N::VertexPosition
                    | N::VertexColor
                    | N::VertexNormal
                    | N::VertexTangent
                    | N::Normal
                    | N::WorldPos
                    | N::LocalPosition
                    | N::Uv
                    | N::Time
                    | N::TangentWorld
                    | N::BitangentWorld
                    | N::ViewDirection
                    | N::ObjectAlbedo
                    | N::ObjectRoughness
                    | N::ObjectMetalness
                    | N::ObjectEmissive
                    | N::TextureAsset2D { .. }
                    | N::BakedTextureAsset2D { .. }
                    | N::TextureAssetParameter { .. }
                    | N::SampleTexture { .. }
                    | N::SamplerState { .. }
                    | N::SampleNormal { .. }
                    | N::ConstantTexture { .. }
                    | N::BakedTexture { .. }
                    | N::ParamScalar { .. }
                    | N::ParamColor { .. }
                    | N::ParamVec2 { .. }
                    | N::ParamVec3 { .. }
                    | N::ConstantScalar { .. }
                    | N::ConstantColor { .. }
                    | N::ConstantVec2 { .. }
                    | N::LiteralConstant { .. }
                    | N::Add
                    | N::Subtract
                    | N::Multiply
                    | N::Divide
                    | N::Saturate
                    | N::Clamp
                    | N::Power
                    | N::Remap
                    | N::Lerp
                    | N::Min
                    | N::Max
                    | N::Dot
                    | N::Cross
                    | N::SplitVec2
                    | N::SplitVec3
                    | N::SplitVec4
                    | N::CombineVec2
                    | N::CombineVec3
                    | N::CombineVec4
                    | N::SunColor
                    | N::SunDirection
                    | N::AmbientGround
                    | N::AmbientSky
                    | N::TangentNormalToWorld
                    | N::Normalize
                    | N::Sin
                    | N::Cos
                    | N::Abs
                    | N::TilingAndOffset
            )
    })
}
fn is_prelit_literal(src: &str) -> bool {
    let v = src.trim();
    let number = |s: &str| s.trim().parse::<f32>().is_ok_and(f32::is_finite);
    if number(v) {
        return true;
    }
    ["vec2f(", "vec3f(", "vec4f("].iter().any(|prefix| {
        v.strip_prefix(*prefix)
            .and_then(|s| s.strip_suffix(')'))
            .is_some_and(|s| {
                let count = s.split(',').count();
                (count == 1 || count == prefix.as_bytes()[3] as usize - b'0' as usize)
                    && s.split(',').all(number)
            })
    })
}

/// The normal stock draws precede graph-Fill. Deferred graph sections follow
/// it, so even one such section may change an equal-depth winner. A mixed
/// frame keeps all original draws rather than guessing which pixels overlap.
pub(crate) fn can_reuse_prelit_fill(
    r: &crate::resources::FrameResources,
    snapshot: &crate::snapshot::RenderSnapshot,
) -> bool {
    r.forward_fill_reuse_enabled
        && snapshot.has_forward
        && snapshot.debug_view == crate::DebugView::Final
        && !snapshot.shadow_debug
        && !r.frame_two_phase
        && r.rt.dither_camera.is_none()
        && !r.deformable_gpu.is_active()
        && r.sg_free_light.is_none()
        && !r.sss_diffusion.needed()
        && r.material_pass_draws.is_empty()
        && r.graph_draws().is_empty()
        && !r.forward_graph_draws().is_empty()
        && r.forward_graph_draws().iter().all(|d| {
            d.pbr_cull().is_none()
                && r.surface_variant(d.variant)
                    .forward
                    .as_ref()
                    .is_some_and(|p| p.prelit_fill.is_some())
        })
        && (0..snapshot.meshes.len()).all(|m| {
            super::gbuffer::canonical_draw_lods(
                r,
                m,
                snapshot
                    .meshes
                    .asset(crate::mesh::MeshId(m as u32))
                    .lod_count(),
                CullRegion::Forward,
            )
            .next()
            .is_none()
        })
}

/// A custom/reordered command schedule can overwrite HDR/depth between Fill
/// and Forward. Require the current producers, reject unknown writes and
/// avoid consuming last frame's state when either producer was skipped.
pub(crate) fn prelit_chain_is_intact<'a>(stages: impl IntoIterator<Item = &'a str>) -> bool {
    let (mut filled, mut lit, mut finished) = (false, false, false);
    for stage in stages {
        if finished {
            if matches!(stage, "gbuffer" | "deferred_light" | "forward_opaque_base") {
                return false;
            }
            continue;
        }
        match stage {
            "gbuffer" if !filled => filled = true,
            "deferred_light" if filled && !lit => lit = true,
            "forward_opaque_base" if filled && lit => finished = true,
            "forward_opaque_base" | "deferred_light" => return false,
            _ if !filled => {}
            "material_passes_pre_light"
            | "decals"
            | "glass_depth"
            | "composite_depth"
            | "depth_pyramid"
            | "debug_wireframe"
            | "debug_overdraw"
            | "ssao"
            | "sao"
            | "shadow_taa"
            | "env_spec"
            | "probe_capture"
            | "probe_prefilter"
            | "sky_bake" => {}
            "sky" if lit => {}
            _ => return false,
        }
    }
    finished
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.resources.frame_forward_fill_reuse {
        ctx.note_skip("Forward color completed in Fill");
        return;
    }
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
    pass.set_bind_group(
        1,
        if ctx.snapshot.decals.is_empty() && !ctx.resources.frame_forward_sss_valid {
            ctx.resources.fwd_light_group(parity)
        } else {
            ctx.resources
                .fwd_receiver_group(parity, ctx.resources.frame_forward_sss_valid)
        },
        &[],
    );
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
        let mesh = crate::mesh::MeshId(gd.mesh);
        let gpu = ctx.resources.mesh(mesh);
        let (geometry, _) = ctx.resources.geometry(0, 0);
        let default_section = gd.pbr_cull().is_some();
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let pipes = variant.and_then(|v| v.forward.as_ref());
        let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
            match pipes {
                Some(p) => (&p.lit, &p.lit_skinned),
                None => ctx.resources.forward_lit_pipeline.draw_pair(
                    &ctx.resources.forward_lit_skinned_pipeline,
                    gd,
                    false,
                    gpu.skin_buffer.is_some(),
                ),
            };
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(mesh))
            .flatten();
        // Every covered fragment that could pass LessEqual here already
        // offered the same depth in Fill. With unchanged depth, it is either
        // the stored winner (including ties), or blocked by something nearer.
        // Equal avoids running the expensive material shader in the holes a
        // preceding alpha/fade discard left in front of the stored surface.
        let pipeline = match pipes.and_then(|p| p.lit_fill_depth.as_ref()) {
            Some(exact)
                if ctx.resources.frame_forward_depth_matched
                    && gpu.skin_buffer.is_none()
                    && tess.is_none()
                    && ctx.snapshot.meshes.asset(mesh).morphs.is_none()
                    && !ctx.resources.deformable_gpu.is_registered(mesh) =>
            {
                exact
            }
            _ => pipeline,
        };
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
        gd.pbr_cull().is_none()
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

    // Current-frame GI/SSR can change authored scattering. Re-split only frames
    // with an actually drawn late scattering graph, not every Forward frame.
    let split_sss = ctx.resources.frame_forward_sss_valid
        && ctx.resources.forward_graph_draws().iter().any(|gd| {
            if gd.pbr_cull().is_some() {
                return false;
            }
            let v = ctx.resources.surface_variant(gd.variant);
            ctx.resources.sss_diffusion.graph_may_scatter(v.uid)
                && v.forward.as_ref().is_some_and(|p| p.late_sss.is_some())
        });
    let stamp = ctx.gpu_stamp("forward opaque resolve");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let attachment = |view, load| {
        Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })
    };
    let targets = [
        attachment(&rt.gi_applied_mips[0], wgpu::LoadOp::Load),
        attachment(
            &rt.sss_diffuse,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        ),
        attachment(&rt.sss_profile, wgpu::LoadOp::Load),
    ];
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("forward opaque resolve"),
        color_attachments: if split_sss {
            &targets[..]
        } else {
            &targets[..1]
        },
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
    pass.set_bind_group(
        1,
        ctx.resources
            .fwd_late_receiver_group(parity, ctx.resources.frame_forward_sss_valid && !split_sss),
        &[],
    );
    pass.set_bind_group(3, ctx.resources.sg_screen_indirect_group(parity), &[]);
    for gd in ctx.resources.forward_graph_draws() {
        if gd.pbr_cull().is_some() {
            continue;
        }
        let Some(late) = ctx
            .resources
            .surface_variant(gd.variant)
            .forward
            .as_ref()
            .and_then(|pipes| {
                if split_sss {
                    pipes.late_sss.as_ref()
                } else {
                    pipes.late.as_ref()
                }
            })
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
    drop(pass);
    if split_sss {
        crate::resources::SssDiffusion::filter(ctx, true);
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

#[cfg(test)]
mod fill_depth_tests {
    use super::*;
    use crate::shader_graph::{SgKind, SgNode, SgNodeKind, ShaderGraph};

    #[test]
    fn prelit_certifies_only_screen_independent_color() {
        let unlit = ShaderGraph::new_unlit("certified");
        assert!(supports_prelit_fill(&unlit, unlit.render_state));
        let pbr = ShaderGraph::new_surface("stock");
        assert!(!supports_prelit_fill(&pbr, pbr.render_state));
        for n in [
            SgNodeKind::ShadowAtten,
            SgNodeKind::ContactShadowAtten,
            SgNodeKind::SampleScreenGi,
            SgNodeKind::Spom,
        ] {
            let mut g = unlit.clone();
            g.nodes.push(SgNode::new(999, [0.0; 2], n));
            assert!(!supports_prelit_fill(&g, g.render_state));
        }
        let mut sss = unlit.clone();
        let out = sss
            .nodes
            .iter_mut()
            .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
            .unwrap();
        out.defaults
            .insert("subsurface_weight".into(), "0.5".into());
        assert!(!supports_prelit_fill(&sss, sss.render_state));
        let mut injected = unlit.clone();
        injected.nodes[0].defaults.insert(
            "emissive".into(),
            "textureLoad(other, vec2i(0), 0).rgb".into(),
        );
        assert!(!supports_prelit_fill(&injected, injected.render_state));
    }

    #[test]
    fn reused_color_requires_one_intact_fill_light_and_forward() {
        let ok = ["gbuffer", "deferred_light", "sky", "forward_opaque_base"];
        assert!(prelit_chain_is_intact(ok));
        for stages in [
            vec!["gbuffer", "sky", "forward_opaque_base"],
            vec!["deferred_light", "gbuffer", "forward_opaque_base"],
            vec![
                "gbuffer",
                "deferred_light",
                "external_hdr_writer",
                "forward_opaque_base",
            ],
            vec![
                "gbuffer",
                "deferred_light",
                "forward_opaque_base",
                "deferred_light",
            ],
        ] {
            assert!(!prelit_chain_is_intact(stages));
        }
    }

    fn accepts(graph: &ShaderGraph) -> bool {
        supports_fill_matched_depth(graph, graph.render_state)
    }

    #[test]
    fn literal_cutout_qualifies_before_and_after_migration_but_authored_wgsl_does_not() {
        // Keep this contract independent of the scene's grass, which now uses deferred SSS.
        let mut cutout = ShaderGraph::new_surface("literal cutout");
        cutout.nodes.push(SgNode::new(
            2,
            [0.; 2],
            SgNodeKind::ConstantTexture {
                path: "fixture/cutout.png".into(),
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        ));
        cutout.edges.push(crate::shader_graph::SgEdge {
            from_node: 2,
            from_port: 1,
            to_node: 1,
            to_port: 6,
        });
        assert!(accepts(&cutout));
        crate::shader_graph::migrate_legacy_textures(&mut cutout).unwrap();
        assert!(cutout
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::SampleTexture { .. })));
        assert!(
            accepts(&cutout),
            "split literal sample keeps the established depth-fill shortcut"
        );
        cutout.nodes[0]
            .defaults
            .insert("alpha".into(), "screen_depth(in.pos.xy)".into());
        assert!(!accepts(&cutout));
    }

    #[test]
    fn fill_depth_contract_rejects_nonwriting_free_and_imports() {
        let graph = ShaderGraph::new_surface("test");
        assert!(accepts(&graph));
        let mut changed = graph.clone();
        changed.render_state.zwrite = false;
        assert!(!accepts(&changed));
        changed = graph.clone();
        changed.kind = SgKind::Free;
        assert!(!accepts(&changed));
        changed = graph.clone();
        changed
            .nodes
            .push(SgNode::new(2, [0.0; 2], SgNodeKind::VertexOutput));
        assert!(!accepts(&changed));
        changed = graph;
        changed.imports.push("custom".into());
        assert!(!accepts(&changed));
    }

    #[test]
    fn actual_plan_must_preserve_fill_and_its_depth() {
        let planned = crate::default_stages();
        let chain = planned.iter().map(|stage| (stage.name, true));
        assert!(fill_depth_chain_is_intact(chain.clone(), false));
        assert!(!fill_depth_chain_is_intact(chain.clone(), true));
        for bypass in ["gbuffer", "fade_depth_copy"] {
            assert!(!fill_depth_chain_is_intact(
                planned
                    .iter()
                    .map(|stage| (stage.name, stage.name != bypass)),
                false
            ));
        }
        assert!(!fill_depth_chain_is_intact(
            [
                ("fade_depth_copy", true),
                ("gbuffer", true),
                ("future_depth_rebuild", true),
                ("forward_opaque_base", true)
            ],
            false
        ));
        assert!(!fill_depth_chain_is_intact(
            [
                ("fade_depth_copy", true),
                ("forward_opaque_base", true),
                ("gbuffer", true)
            ],
            false
        ));
    }
}
