//! `gi_trace`, `gi_apply` — SSRTGI «полный картофель» (Tiny Glade, фаза 3).
//!
//! Трассировка в ¼ разрешении: 1 косинус-луч на тексель, мапч по глубине
//! (пересечение по смене знака), попадание — радианс сцены с SSR, промах —
//! процедурное небо. Направление вращается по кадру — шум дожимает TAA.
//! Применение: косинус-боссинг (irradiance × albedo × k) в gi_applied,
//! вход тумана. BVH-фолбэк промахов и глубинная фильтрация апсемпла —
//! фаза 4 (сейчас это честно зафиксировано в спеке).

use crate::resources::directional_sh::DirectionalShSet;
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

// Webray-непрямое освещение (фаза 5e) живёт в отдельной ветке
// pathtrace.wgsl + стадии indirect_apply; подавление двойного учёта SSRTGI —
// через extract() (gi_enabled && !indirect_enabled → frame.post.z = 0).
// Обе стадии всё равно идут каждый кадр, но при post.z = 0 шейдер gi_trace
// рано выходит нулём (весь марш — ~7.5 мс GPU впустую), а gi_apply идти
// обязан: это ещё и проход сцены в gi_applied (вход тумана), его пропуск
// ломает цепочку.

pub fn run_trace(ctx: &mut FrameContext) {
    if ctx.snapshot.world_cascade_active() {
        let stamp = ctx.gpu_stamp_compute("gi world cascade update");
        ctx.resources.rt.world_cascade.update(ctx.encoder, stamp);
    }
    let stamp = ctx.gpu_stamp("gi trace");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    if let Some((sh, pipeline)) = rt
        .directional_sh()
        .and_then(|sh| sh.trace_pipeline().map(|pipeline| (sh, pipeline)))
    {
        let [l00, y, z, x] = sh
            .set(DirectionalShSet::Current)
            .attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let attachments = [
            l00,
            y,
            z,
            x,
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gi,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
            }),
        ];
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gi trace directional"),
            color_attachments: &attachments,
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.gi_trace_group(parity), &[]);
        if let Some(native) = &ctx.resources.native_rt {
            pass.set_bind_group(2, &native.group, &[]);
        }
        pass.draw(0..3, 0..1);
        drop(pass);
        if let Some(temporal) = sh.temporal() {
            let stamp = ctx.gpu_stamp("gi SH temporal");
            temporal.resolve(ctx.encoder, sh, ctx.resources.frame_group(), stamp);
            ctx.note_pass("gi SH history copy");
            temporal.commit_history(ctx.encoder, sh);
            if ctx.snapshot.directional_gi.spatial {
                if let Some(filter) = rt.signal_filters.as_ref().and_then(|f| f.sh.as_ref()) {
                    ctx.note_pass("SH GI variance-guided atrous");
                    filter.run(ctx.encoder, sh);
                } else {
                    let stamp = ctx.gpu_stamp("gi SH spatial");
                    temporal.spatial.resolve(ctx.encoder, sh, stamp);
                }
            }
            // Filtered already contains the temporal output when spatial is disabled.
        }
    } else {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gi trace"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: rt.rgb_motion.as_ref().map_or(&rt.gi, |m| &m.fresh),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        let pipeline = if ctx.snapshot.world_cascade_active() {
            &ctx.resources.gi_world_trace_pipeline
        } else {
            &ctx.resources.gi_trace_pipeline
        };
        pass.set_pipeline(pipeline.get(crate::stage::needs_gi_triangle_trace(ctx.snapshot)));
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.gi_trace_group(parity), &[]);
        if let Some(native) = &ctx.resources.native_rt {
            pass.set_bind_group(2, &native.group, &[]);
        }
        pass.draw(0..3, 0..1);
        drop(pass);
        if let Some(history) = &rt.rgb_motion {
            let stamp = ctx.gpu_stamp("gi rgb temporal");
            history.resolve(ctx.encoder, &rt.gi, parity as usize, stamp);
        }
    }

    // RGB history follows the actual GI texture extent.
    // No consumer can read RGB history while accumulation is disabled.
    // The scene key includes both flags, so re-enable always starts fresh.
    // Directional SH's separate history/guide is still committed above.
    let filter = rt.signal_filters.as_ref().and_then(|f| f.gi.as_ref());
    let filter_rgb = filter.is_some() && rt.directional_sh().is_none() && ctx.snapshot.gi_enabled;
    if (!ctx.snapshot.gi_accum_enabled || !ctx.snapshot.gi_enabled) && !filter_rgb {
        return;
    }
    let size = (rt.gi_tex.width(), rt.gi_tex.height());
    ctx.encoder.copy_texture_to_texture(
        rt.gi_tex.as_image_copy(),
        rt.gi_hist_tex.as_image_copy(),
        wgpu::Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
    );
    if filter_rgb {
        ctx.note_pass("RGB GI variance-guided atrous");
        filter.unwrap().run_rgb(
            ctx.encoder,
            ctx.resources.frame_group_compute(),
            &ctx.resources.rt.gi,
        );
    }
}

pub fn run_apply(ctx: &mut FrameContext) {
    let directional = ctx
        .resources
        .rt
        .directional_sh()
        .and_then(|sh| sh.apply())
        .is_some();
    let stamp = ctx.gpu_stamp(if directional {
        "gi apply directional"
    } else {
        "gi apply"
    });
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    if let Some(apply) = rt.directional_sh().and_then(|sh| sh.apply()) {
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied_mips[0],
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: CLEAR_BLACK,
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gi apply directional"),
            color_attachments: &attachments,
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&apply.pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.gi_apply_group(parity), &[]);
        pass.set_bind_group(2, &apply.group, &[]);
        pass.set_bind_group(3, &apply.apv_group, &[]);
        pass.draw(0..3, 0..1);
        return;
    }
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "gi apply",
        &ctx.resources.gi_apply_pipeline,
        ctx.resources.gi_apply_group(parity),
        // gi_applied несёт мип-цепочку (размытие проб стекла) — attachment
        // обязан быть single-mip: пишем вью уровня 0.
        &rt.gi_applied_mips[0],
        CLEAR_BLACK,
        stamp,
    );
}
