//! `bloom_down`, `bloom_up` — bloom пирамидой (пост-стек Beautify).
//!
//! Даунсемпл 5 уровней (½…1/32) из выхода TAA с bright-pass на первом,
//! затем прогрессивный tent-апсемпл с ре-аддом слоёв; финальный up0 (½-res)
//! читает композит и аддит до тонмапа. Интенсивность 0 — стадии пропускают
//! (приём тумана: выключенный эффект не меняет картинку).

use crate::stage::FrameContext;

pub fn run_down(ctx: &mut FrameContext) {
    if ctx.snapshot.post.bloom_intensity <= 0.0 {
        return;
    }
    let parity = (ctx.frame_index % 2) as usize;
    let targets = [
        &ctx.resources.rt.bloom_d0,
        &ctx.resources.rt.bloom_d1,
        &ctx.resources.rt.bloom_d2,
        &ctx.resources.rt.bloom_d3,
        &ctx.resources.rt.bloom_d4,
    ];
    for (i, target) in targets.iter().enumerate() {
        // Уровень 0 читает выход TAA по паритету (как композит), далее —
        // предыдущий мип.
        let group = ctx.resources.bloom_down_group(if i == 0 { parity } else { i + 1 });
        let pipeline = if i == 0 {
            &ctx.resources.bloom_down0_pipeline
        } else {
            &ctx.resources.bloom_down_pipeline
        };
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(&format!("bloom down {i}")),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

pub fn run_up(ctx: &mut FrameContext) {
    if ctx.snapshot.post.bloom_intensity <= 0.0 {
        return;
    }
    // up3 = tent(d4)+d3 … up0 = tent(u1)+d0; композит читает up0.
    let targets = [
        &ctx.resources.rt.bloom_u3,
        &ctx.resources.rt.bloom_u2,
        &ctx.resources.rt.bloom_u1,
        &ctx.resources.rt.bloom_u0,
    ];
    for (j, target) in targets.iter().enumerate() {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(&format!("bloom up {j}")),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.bloom_up_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.bloom_up_group(j), &[]);
        pass.draw(0..3, 0..1);
    }
}
