//! `shadow_taa` — мягкие тени Tiny Glade (фаза 5b), два прохода:
//!
//! 1. **Марч** (shadow_march.wgsl, экранное разрешение): блокер-поиск в
//!    атласе с дуэтом «линейный+point» сэмплеров и диском тапов радиуса
//!    полутени (радиус ∝ зазору приёмник-блокер — контактное затвердевание).
//! 2. **Накопление** (shadow_taa.wgsl): dedicated-аккумулятор теней
//!    (приём Unigine «свой временной накопитель у каждого SS-эффекта»):
//!    репроекция по prev_view_proj, кламп к min/max 3×3, длинная история.
//!    Лайт-пасс читает свежее поле билинейно — одна выборка вместо марча.

use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    crate::resources::ContactShadows::trace(ctx);
    crate::resources::ContactShadows::resolve(ctx);
    run_csm(ctx);
    crate::resources::ContactShadows::combine(ctx);
}

/// CSM has no dependency on the current contact RT output. On the physical
/// compute path this is recorded in graphics_mid while compute traces rays.
pub(crate) fn run_csm(ctx: &mut FrameContext) {
    // Стадия не гейтится тоглом shadow_taa_enabled: лайт-пасс читает историю
    // (shadow_hist), без марча и записи она замерла бы. Выключение тогла
    // поднимает вес истории frame.taa.w до 1.0 (stage.rs) — resolve пишет
    // сырой марч без смешивания.
    // Смена мира (загрузка сцены) тоже сбрасывает: render() гасит prev_csm
    // по scene_serial → build_frame_uniform получает shadow_history=false →
    // вес истории 1.0 → этот кадр перезаписывает историю свежим марчем.
    // Крайний случай «на кадре смены нет солнца» здесь пропускается — тогда
    // история сойдётся сама за десятки кадров (вес 0.15/кадр).
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;

    // 1. Сырой марч видимости.
    if ctx.resources.rt.shadow_denoiser.is_some() {
        let stamp = ctx.gpu_stamp("shadow march + penumbra");
        let denoiser = ctx.resources.rt.shadow_denoiser.as_ref().unwrap();
        denoiser
            .penumbra
            .as_ref()
            .unwrap()
            .march(ctx.encoder, ctx.resources, stamp);
        crate::passes::shadow_denoise::run(ctx);
        return;
    }
    let stamp = ctx.gpu_stamp("shadow march");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "shadow march",
        &ctx.resources.shadow_march_pipeline,
        ctx.resources.shadow_march_group(),
        &ctx.resources.rt.shadow_vis,
        wgpu::LoadOp::Clear(wgpu::Color::WHITE),
        stamp,
    );

    // 1b. Пространственный blur (PCSS-шум до накопления): сепарабельный
    // H/V ping-pong vis→tmp→vis — накопление ниже читает vis как раньше.
    if ctx.snapshot.shadows.blur_enabled {
        let stamp = ctx.gpu_stamp("shadow blur h");
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "shadow blur h",
            &ctx.resources.shadow_blur_pipeline_h,
            ctx.resources.shadow_blur_h_group(),
            &ctx.resources.rt.shadow_blur_tmp,
            wgpu::LoadOp::Clear(wgpu::Color::WHITE),
            stamp,
        );
        let stamp = ctx.gpu_stamp("shadow blur v");
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "shadow blur v",
            &ctx.resources.shadow_blur_pipeline_v,
            ctx.resources.shadow_blur_v_group(),
            &ctx.resources.rt.shadow_vis,
            wgpu::LoadOp::Clear(wgpu::Color::WHITE),
            stamp,
        );
    }

    // 2. Накопление: история prev → свежая история (пари чередует A/B).
    let stamp = ctx.gpu_stamp("shadow taa");
    let out_view = if parity % 2 == 0 {
        &ctx.resources.rt.csm_hist_a
    } else {
        &ctx.resources.rt.csm_hist_b
    };
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "shadow taa",
        &ctx.resources.shadow_taa_pipeline,
        ctx.resources.shadow_taa_group(parity),
        out_view,
        wgpu::LoadOp::Clear(wgpu::Color::WHITE),
        stamp,
    );
    // Contact shadows are combined later, never fed into CSM history.
}
