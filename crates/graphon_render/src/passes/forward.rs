//! `forward_transparent` — прозрачности и частицы поверх LightBuffer.
//!
//! Целевой дизайн (фаза 1): список `Transparent` (back-to-front), чтение
//! GBuffer для софт-интеграции прозрачного с отложенным светом; рефракция —
//! через искажение выборки (Unigine), не честный изгиб луча (урок Tiny Glade:
//! честная рефракция «уплощает» мелководье).

use crate::stage::FrameContext;

pub fn run(_ctx: &mut FrameContext) {
    // Фаза 1: forward-пасс по списку Transparent.
}
