//! `path_trace` — прогрессивный path-трассировщик (фаза 5d, стиль webray).
//!
//! Два compute-диспетча 8×8 (структура Unigine «эффект → temporal»):
//! cs_trace копит сэмпл кадра в pt_raw, cs_resolve репроецирует историю
//! (ping-pong pt_accum_a/b по паритету кадра) и пишет HDR-среднее в pt_display.
//! Две ветки трассировки (по режиму):
//! DebugView::PathTrace — полный трассировщик от камеры (композит mode 14);
//! остальные режимы — непрямое освещение от видимой поверхности (GBuffer),
//! применяемое стадией indirect_apply аддитивно к LightBuffer. Полный reset —
//! смена режима (shadows.z), а в режиме PathTrace ещё и движение камеры:
//! камера входит в ключ сброса (pt_scene_key), поскольку её радианс
//! камерозависим — усреднение по позам дало бы смаз. В остальных режимах
//! движение камеры обрабатывает сам temporal (репроекция + валидация).

use crate::debug_view::DebugView;
use crate::resources::PT_WORKGROUP;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let pt_mode = ctx.snapshot.debug_view == DebugView::PathTrace;
    // Режим дебага `indirect` самодостаточен: он показывает именно этот
    // терм, поэтому ядро считается и при GiMode::Off — иначе в накопителе
    // оставался бы устаревший кадр (кернел бы не запускался).
    let indirect_view = ctx.snapshot.debug_view == DebugView::Indirect;
    if pt_mode || indirect_view || ctx.snapshot.indirect_enabled {
        // Паритет истории: чётный кадр пишет B (читая A), нечётный — наоборот.
        let parity = (ctx.frame_index % 2) as u32;
        let (w, h) = ctx.target_size;
        let groups = (w.div_ceil(PT_WORKGROUP), h.div_ceil(PT_WORKGROUP));

        // Структура Unigine: эффект (cs_trace → pt_raw), затем его собственный
        // temporal-накопитель (cs_resolve → pt_display + история).
        // Два отдельных compute-пасса: pt_raw пишется в первом и читается во
        // втором — в одной области видимости wgpu запретил бы такие usages.
        {
            let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("pathtrace trace"),
                timestamp_writes: None,
            });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_bind_group(1, ctx.resources.pt_group(parity), &[]);
            c.set_pipeline(&ctx.resources.pt_trace_pipeline);
            c.dispatch_workgroups(groups.0, groups.1, 1);
        }
        {
            let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("pathtrace resolve"),
                timestamp_writes: None,
            });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_bind_group(1, ctx.resources.pt_group(parity), &[]);
            c.set_pipeline(&ctx.resources.pt_resolve_pipeline);
            c.dispatch_workgroups(groups.0, groups.1, 1);
        }
    }

    // Снимок глубины ДЛЯ СЛЕДУЮЩЕГО кадра: валидация «information lost» в
    // cs_resolve сравнивает глубину ПРОШЛОГО кадра в репроецированном пикселе
    // (иначе дисокклюзия за движущимся объектом не детектится — верификация
    // фазы 5g показала шлейф-призрак за прыгающим кубом). Копия в конце кадра:
    // после диспетчей здесь g_depth — глубина текущего кадра, к следующему
    // resolve'у она становится «прошлой». Копия безусловная: пока трассировщик
    // выключен (SSRTGI/Off), история глубины не застаивается.
    ctx.encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &ctx.resources.rt.depth_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::DepthOnly,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &ctx.resources.rt.pt_depth_hist_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::DepthOnly,
        },
        wgpu::Extent3d {
            width: ctx.resources.rt.size.0,
            height: ctx.resources.rt.size.1,
            depth_or_array_layers: 1,
        },
    );
}
