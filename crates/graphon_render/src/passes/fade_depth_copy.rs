//! `fade_depth_copy` — mesh blend (depth fade) для opaque.
//!
//! Одна копия rt.depth → rt.depth_fade между depth_prepass и gbuffer:
//! fade-инстансы в prepass не пишут (fs_prepass discard по params6.z),
//! поэтому копия содержит глубину ЧУЖОЙ геометрии — gbuffer/forward
//! шейдеры сэмплируют её как scene-z для затухания покрытия у пересечения
//! (self-hit исключён архитектурно, как у проб стекла).
//!
//! Гейт — fade_copy_active: копия нужна для mesh fade ИЛИ для particle
//! ShadowCaster с DepthFade. Во втором случае стадия расположена до теней,
//! чтобы g_depth был из текущего кадра, а не из предыдущего.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !crate::passes::gbuffer::fade_copy_active(ctx) {
        ctx.note_skip("scene-depth copy не нужна / prepass не активен");
        return;
    }
    ctx.note_pass("fade depth copy");
    let rt = &ctx.resources.rt;
    ctx.encoder.copy_texture_to_texture(
        rt.depth_tex.as_image_copy(),
        rt.depth_fade_tex.as_image_copy(),
        wgpu::Extent3d {
            width: rt.size.0.max(1),
            height: rt.size.1.max(1),
            depth_or_array_layers: 1,
        },
    );
}
