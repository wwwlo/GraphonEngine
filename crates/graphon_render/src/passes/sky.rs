//! `sky_bake`, `sky` — небо прямо в LightBuffer (emissive-семантика Flax).
//!
//! Фаза 1: процедурный градиент + солнечный диск; перекрытие проверяется
//! вручную по depth (textureLoad + discard), без depth-attachment.
//! Фаза 2: HDRI equirect / sky-граф (бейк — пасс ниже, сэмпл как env).
//! Фаза 3: скайбокс-кубмапа, LUT-атмосфера (Unigine Common Pass / Bevy).

use std::sync::atomic::{AtomicU8, Ordering};

use crate::stage::{fullscreen_draw, FrameContext};

/// Присутствие sky-графа в прошлом кадре: 0 — старт (неизвестно),
/// 1 — не задан, 2 — задан. Смена состояния логируется один раз,
/// а не каждый кадр.
static SKY_GRAPH_WAS: AtomicU8 = AtomicU8::new(0);

/// Sky-граф (класс Sky): оценка радианса в equirect-бейк каждым кадром —
/// анимированные графы (Время, солнце) работают живьём. Пайплайн и страница
/// параметров — как у пост-графов (bgl_sg_post, dynamic offset).
pub fn run_bake(ctx: &mut FrameContext) {
    let state: u8 = if ctx.snapshot.sky_graph.is_some() {
        2
    } else {
        1
    };
    if SKY_GRAPH_WAS.swap(state, Ordering::Relaxed) != state {
        if state == 1 {
            log::info!("sky_bake skip: граф не задан");
        } else {
            log::info!("sky_bake: граф задан");
        }
    }
    let Some(g) = &ctx.snapshot.sky_graph else {
        ctx.note_skip("sky-граф не задан");
        return;
    };
    let Some(vi) = ctx
        .resources
        .surface_variants
        .iter()
        .position(|v| v.uid == g.uid && v.error.is_none() && v.sky_bake.is_some())
    else {
        let variants: Vec<String> = ctx
            .resources
            .surface_variants
            .iter()
            .map(|v| {
                format!(
                    "uid {} err {:?} sky {}",
                    v.uid,
                    v.error.is_some(),
                    v.sky_bake.is_some()
                )
            })
            .collect();
        log::info!(
            "sky_bake skip: вариант не найден для uid {}; варианты: {variants:?}",
            g.uid
        );
        ctx.note_skip("sky-граф: вариант не скомпилирован");
        return;
    };
    ctx.note_pass("sky graph bake");
    // Бейк создаётся в prepare (ensure_sky_bake) раньше любого кадра с
    // графом — здесь он есть безусловно.
    let bake_view = ctx
        .resources
        .sky_bake_view()
        .expect("sky bake: текстура не создана");
    let variant = ctx.resources.surface_variant(vi);
    let pipeline = variant
        .sky_bake
        .as_ref()
        .expect("sky-вариант без пайплайна");
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("sky graph bake"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: bake_view,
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
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(
        1,
        ctx.resources.post_group(0),
        &[crate::resources::sg_params_page_offset(
            crate::resources::SG_SKY_PARAM_PAGE,
        )],
    );
    pass.draw(0..3, 0..1);
}

pub fn run(ctx: &mut FrameContext) {
    ctx.note_pass("sky");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sky",
        &ctx.resources.sky_pipeline,
        ctx.resources.sky_group(),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
        stamp,
    );
}
