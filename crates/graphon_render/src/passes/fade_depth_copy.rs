//! `fade_depth_copy` — mesh blend (depth fade) для opaque.
//!
//! Одна копия rt.depth → rt.depth_fade между depth_prepass и gbuffer:
//! fade-инстансы в prepass не пишут (fs_prepass discard по params6.z),
//! поэтому копия содержит глубину ЧУЖОЙ геометрии — gbuffer/forward
//! шейдеры сэмплируют её как scene-z для затухания покрытия у пересечения
//! (self-hit исключён архитектурно, как у проб стекла).
//!
//! Гейт — fade_copy_active (has_fade && prepass_active): без fade-материалов
//! копия не снимается (ноль стоимости), при material-override/пустом пуле
//! prepass не отработал — копировать нечего (fade-код там и не исполняется).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !crate::passes::gbuffer::fade_copy_active(ctx) {
        ctx.note_skip("нет fade-материалов / prepass не активен");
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
