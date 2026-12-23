//! Same-frame GPU choice: exactly one path can submit non-empty draws.
use super::{bind_graph_geometry, draw_sorted_layered, snapshot_previous_transparent_layers};
use crate::{
    DebugView,
    mesh::MeshId,
    resources::{self, FrameResources, GraphDraw},
    stage::FrameContext,
};
use wgpu::*;

#[derive(Clone, Copy)]
pub(super) enum DrawGate {
    Direct,
    Fallback,
    Rank(u32),
}
impl DrawGate {
    pub(super) fn bank(self) -> Option<u32> {
        match self {
            Self::Direct => None,
            Self::Fallback => Some(0),
            Self::Rank(r) => Some(1 + r),
        }
    }
    pub(super) fn args(self, f: &FrameResources) -> Option<(&Buffer, u64)> {
        let rank = match self {
            Self::Direct => return None,
            Self::Fallback => None,
            Self::Rank(r) => Some(r),
        };
        let b = f.hybrid.buffer.as_ref().expect("prepared Hybrid");
        Some((&b.indirect, b.fullscreen_offset(rank)))
    }
    /// All four decisions (pipeline, group, arguments and geometry) must agree.
    /// A topology/deformation discovered late never uses a speculative direct draw.
    pub(super) fn fast_material<'a>(
        self,
        f: &'a FrameResources,
        d: &GraphDraw,
    ) -> Option<&'a resources::hybrid_material::DirectHybridMaterial> {
        if !matches!(self, Self::Rank(_))
            || !f.hybrid.direct_geometry
            || f.frame_two_phase
            || d.count != 1
        {
            return None;
        }
        let mesh = MeshId(d.mesh);
        if d.lod == 0
            && (f.tess_state(mesh).is_some() || f.deformable_gpu.previous_positions(mesh).is_some())
        {
            return None;
        }
        f.hybrid.buffer.as_ref()?.direct_group.as_ref()?;
        material(f, d).direct.as_ref()
    }
    pub(super) fn bind_fast<'a>(
        self,
        pass: &mut RenderPass<'a>,
        f: &'a FrameResources,
        index: usize,
    ) {
        let b = f.hybrid.buffer.as_ref().expect("prepared Hybrid");
        let offsets = match self {
            Self::Rank(rank) => b.draw_uniform_offsets(index, rank),
            _ => unreachable!("only a Hybrid rank uses the fast mesh gate"),
        };
        pass.set_bind_group(
            2,
            b.direct_group.as_ref().expect("verified optional gate"),
            &offsets,
        );
    }
    pub(super) fn draw_mesh<'a>(
        self,
        pass: &mut RenderPass<'a>,
        f: &'a FrameResources,
        d: &GraphDraw,
        i: usize,
        fast: bool,
    ) {
        if fast {
            // Fixed, bounds-checked static CPU ranges only; VS rejects an inactive
            // bank before touching cull[ii], instances, displacement or SG inputs.
            debug_assert!(!f.frame_two_phase && d.count == 1);
            pass.draw_indexed(d.first_index..d.first_index + d.index_count, 0, 0..1);
            return;
        }
        let rank = match self {
            Self::Direct => {
                f.draw_camera_graph(pass, d, false);
                return;
            }
            Self::Fallback => None,
            Self::Rank(r) => Some(r),
        };
        let b = f.hybrid.buffer.as_ref().expect("prepared Hybrid");
        pass.draw_indexed_indirect(&b.indirect, b.draw_offset(i, rank));
    }
}

pub(super) fn load_color(view: &TextureView) -> RenderPassColorAttachment<'_> {
    RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: Operations {
            load: LoadOp::Load,
            store: StoreOp::Store,
        },
    }
}

fn bind_material<'a>(
    pass: &mut RenderPass<'a>,
    f: &'a FrameResources,
    d: &GraphDraw,
    idx: usize,
    rank: u32,
    fast: bool,
) {
    bind_graph_geometry(pass, f, d);
    let offset = f.camera_graph_offset(d.byte_offset, false);
    if d.variant == resources::DEFAULT_PIPELINE_VARIANT {
        pass.set_bind_group(1, f.glass_group(), &[offset]);
    } else {
        pass.set_bind_group(1, f.glass_sg(), &[offset, d.params_offset]);
    }
    if fast {
        DrawGate::Rank(rank).bind_fast(pass, f, idx);
    } else {
        let b = f.hybrid.buffer.as_ref().unwrap();
        pass.set_bind_group(2, &b.group, &b.draw_uniform_offsets(idx, rank));
    }
}

fn material<'a>(
    f: &'a FrameResources,
    d: &GraphDraw,
) -> &'a resources::hybrid_material::HybridMaterial {
    if d.variant == resources::DEFAULT_PIPELINE_VARIANT {
        f.hybrid_default.as_ref()
    } else {
        f.surface_variant(d.variant).hybrid.as_ref()
    }
    .expect("all material variants validated before enabling Hybrid")
}

pub(super) fn is_refractive(f: &FrameResources, d: &GraphDraw) -> bool {
    d.variant == resources::DEFAULT_PIPELINE_VARIANT || {
        let v = f.surface_variant(d.variant);
        v.error.is_some() || !v.glass_blended || v.glass_oit.is_none()
    }
}

fn gather(ctx: &mut FrameContext) {
    let stamp = ctx.gpu_stamp("hybrid gather");
    let f = ctx.resources;
    let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("Hybrid visible fragment gather"),
        color_attachments: &[],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &f.rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        ..Default::default()
    });
    pass.set_bind_group(0, f.frame_group(), &[]);
    for (i, d) in f.glass_graph_draws().iter().enumerate() {
        pass.set_pipeline(&material(f, d).gather);
        bind_material(&mut pass, f, d, i, 0, false);
        f.draw_camera_graph(&mut pass, d, false);
    }
}

fn replay(ctx: &mut FrameContext, rank: u32, refractive_only: Option<bool>) {
    let stamp = ctx.gpu_stamp("hybrid material replay");
    let f = ctx.resources;
    let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("Hybrid material + motion at fragment depth"),
        color_attachments: &[
            Some(load_color(&f.rt.transparency_color)),
            Some(load_color(&f.rt.transparent_motion.view)),
        ],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &f.rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        ..Default::default()
    });
    pass.set_bind_group(0, f.frame_group(), &[]);
    for (i, d) in f.glass_graph_draws().iter().enumerate() {
        if refractive_only.is_some_and(|filter| filter != is_refractive(f, d)) {
            continue;
        }
        let m = material(f, d);
        let mesh = MeshId(d.mesh);
        let previous = if d.lod == 0 && f.tess_state(mesh).is_none() {
            f.deformable_gpu.previous_positions(mesh)
        } else {
            None
        };
        let gate = DrawGate::Rank(rank);
        let fast = gate.fast_material(f, d);
        let pipe = if let Some(fast) = fast {
            &fast.replay
        } else if previous.is_some() {
            if f.deformable_gpu
                .vertex_composition_state(mesh)
                .is_some_and(|(_, reset)| reset)
            {
                &m.deform_reset
            } else {
                &m.deform
            }
        } else {
            &m.replay
        };
        pass.set_pipeline(pipe);
        bind_material(&mut pass, f, d, i, rank, fast.is_some());
        if let Some(previous) = previous {
            pass.set_vertex_buffer(1, previous.slice(..));
        }
        gate.draw_mesh(&mut pass, f, d, i, fast.is_some());
    }
}

pub(super) fn run(ctx: &mut FrameContext) {
    let f = ctx.resources;
    let k = f.hybrid.buffer.as_ref().unwrap();
    k.clear(ctx.encoder);
    gather(ctx);
    let rank_stamp = ctx.gpu_stamp_compute("hybrid fragment rank");
    let command_stamp = ctx.gpu_stamp_compute("hybrid schedule select");
    k.resolve_timed(
        ctx.encoder,
        f.cull_buffer(),
        &f.hybrid.draws,
        rank_stamp,
        command_stamp,
    );
    k.record_stats(ctx.encoder, ctx.frame_index);
    // Sorted is the exact original path and uses original motion/alpha/discard.
    // Ordinary frames submit no fallback geometry. Conditional snapshot triangles are clipped.
    draw_sorted_layered(ctx, DrawGate::Fallback);
    for rank in 0..k.layers {
        let gate = DrawGate::Rank(rank);
        // The first occupied global rank already has the immutable opaque HDR source.
        if rank != 0 {
            snapshot_previous_transparent_layers(ctx, DrawGate::Rank(rank - 1));
        }
        if ctx.snapshot.debug_view == DebugView::RefractionChange {
            // At a given rank at most one fragment owns a pixel. Capture the
            // refractive subset before unrelated alpha/additive contributions.
            replay(ctx, rank, Some(true));
            if let Some(debug) = &f.rt.transparency_debug {
                debug.add_layer(ctx.encoder, gate.args(f));
            }
            replay(ctx, rank, Some(false));
        } else {
            replay(ctx, rank, None)
        }
    }
    ctx.note_pass("GPU fragment-depth layers / same-frame Sorted overflow");
}
