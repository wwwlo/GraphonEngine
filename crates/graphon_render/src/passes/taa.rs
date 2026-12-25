//! `taa` — temporal AA после лайтинга, до поста (Flax).
//!
//! Джиттер проекции навешивается на CPU (stage.rs, Гальтон 2/3);
//! здесь — репроекция по prev_view_proj, клампинг истории по 3×3
//! окрестности, ping-pong history по паритету кадра.

use crate::stage::{CLEAR_BLACK, FrameContext, fullscreen_draw};

pub fn run(ctx: &mut FrameContext) {
    crate::passes::post::run_before_taa(ctx);
    let parity = (ctx.frame_index % 2) as u32;
    if ctx.resources.rt.dither_camera.is_some() {
        let resources = ctx.resources;
        let out = resources.taa_out_view(parity);
        resources
            .rt
            .dither_camera
            .as_ref()
            .unwrap()
            .resolve(ctx, out);
    } else {
        let stamp = ctx.gpu_stamp("taa");
        let out = ctx.resources.taa_out_view(parity);
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "taa",
            &ctx.resources.taa_pipeline,
            ctx.resources
                .taa_input_group(parity, !ctx.post_plan.before_taa.is_empty()),
            out,
            CLEAR_BLACK,
            stamp,
        );
    }
    copy_history(ctx);
}

pub(crate) fn copy_history(ctx: &mut FrameContext) {
    // Прошлокадровые снимки для дисокклюзионной валидации fs_taa (глубина и
    // id-маска). Копия ПОСЛЕ draw: валидация этого кадра уже отработала по
    // истории позапрошлого. Свои текстуры (не pt_*_hist): pathtrace-стадия
    // идёт раньше TAA, и её истории к этому моменту уже содержат текущий
    // кадр. Безусловные: при выключенном TAA истории не застаиваются.
    ctx.note_pass("taa history copy");
    for (src, dst, aspect) in [
        (
            &ctx.resources.rt.depth_tex,
            &ctx.resources.rt.taa_depth_hist_tex,
            wgpu::TextureAspect::DepthOnly,
        ),
        (
            &ctx.resources.rt.mask_tex,
            &ctx.resources.rt.taa_id_hist_tex,
            wgpu::TextureAspect::All,
        ),
    ] {
        ctx.encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect,
            },
            wgpu::TexelCopyTextureInfo {
                texture: dst,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect,
            },
            wgpu::Extent3d {
                width: ctx.resources.rt.size.0,
                height: ctx.resources.rt.size.1,
                depth_or_array_layers: 1,
            },
        );
    }
}
