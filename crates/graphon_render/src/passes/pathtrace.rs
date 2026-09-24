//! `path_trace` — прогрессивный path-трассировщик (фаза 5d, стиль webray).
//!
//! Один compute-диспетч 8×8: по 1 сэмплу на пиксель за кадр, накопление в
//! pt_accum, HDR-среднее — в pt_display. Две ветки кернела (по режиму):
//! DebugView::PathTrace — полный трассировщик от камеры (композит mode 14);
//! остальные режимы — непрямое освещение от видимой поверхности (GBuffer),
//! применяемое стадией indirect_apply аддитивно к LightBuffer. Reset по
//! камере/режиму (shadows.z) — при движении 1spp шум, в покое сходимость.

use crate::debug_view::DebugView;
use crate::resources::PT_WORKGROUP;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let pt_mode = ctx.snapshot.debug_view == DebugView::PathTrace;
    if !pt_mode && !ctx.snapshot.indirect_enabled {
        return; // непрямое выключено (SSRTGI-путь) и PT-режим не активен
    }

    let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("pathtrace"),
        timestamp_writes: None,
    });
    c.set_pipeline(&ctx.resources.pt_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.pt_group(), &[]);
    let (w, h) = ctx.target_size;
    c.dispatch_workgroups(w.div_ceil(PT_WORKGROUP), h.div_ceil(PT_WORKGROUP), 1);
}
