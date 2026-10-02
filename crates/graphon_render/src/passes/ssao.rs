//! `ssao` — полусферическое ambient-затенение по depth+нормалям (фаза 2а).
//! Пишет R8-текстуру, которую читает `deferred_light` (ambient-слагаемое) и
//! композит (debug view). Смягчение шум-паттерна берёт на себя TAA.

use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    fullscreen_draw(ctx.encoder, &ctx.resources, 
        "ssao",
        &ctx.resources.ssao_pipeline,
        ctx.resources.ssao_group(),
        &ctx.resources.rt.ssao,
        wgpu::LoadOp::Clear(wgpu::Color::WHITE),
    );
}
