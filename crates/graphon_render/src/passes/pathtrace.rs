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
    let tracer_active = pt_mode || indirect_view || ctx.snapshot.indirect_enabled;
    if !tracer_active {
        ctx.note_skip("трассировщик выключен (копия истории глубины всё равно идёт)");
    }
    if tracer_active {
        if !pt_mode {
            ctx.side_effects.indirect_frame_sky =
                Some((ctx.frame_index, ctx.resources.sky_plan.source));
        }
        // Паритет истории: чётный кадр пишет B (читая A), нечётный — наоборот.
        let parity = (ctx.frame_index % 2) as u32;
        let (w, h) = ctx.target_size;
        let groups = (w.div_ceil(PT_WORKGROUP), h.div_ceil(PT_WORKGROUP));

        // Структура Unigine: эффект (cs_trace → pt_raw), затем его собственный
        // temporal-накопитель (cs_resolve → pt_display + история).
        // Два отдельных compute-пасса: pt_raw пишется в первом и читается во
        // втором — в одной области видимости wgpu запретил бы такие usages.
        let resources = ctx.resources;
        let wavefront = pt_mode && resources.wavefront.encode(ctx);
        let split = if pt_mode {
            Err("")
        } else {
            resources.webray_profile.encode(ctx)
        };
        let fallback = if pt_mode && resources.webray_profile.requested {
            "camera_pt_not_indirect"
        } else {
            split.as_ref().err().copied().unwrap_or("")
        };
        let split_resolve = split.ok();
        ctx.report.webray_context = Some(crate::profiler_export::WebRayContext {
            mode: if pt_mode { "camera_pt" } else { "indirect_gi" },
            path: if wavefront {
                "wavefront"
            } else if split_resolve.is_some() {
                "split"
            } else {
                "fused"
            },
            fallback,
            proxy_breakdown: split_resolve.as_ref().is_some_and(|s| s.proxy_breakdown),
            audit: if wavefront || split_resolve.is_some() {
                "off"
            } else {
                resources.webray_profile.audit_page
            },
            ..Default::default()
        });
        if !wavefront && split_resolve.is_none() {
            let stamp = ctx.gpu_stamp_compute("pathtrace trace");
            let mut c = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pathtrace trace"),
                    timestamp_writes: stamp,
                });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_bind_group(1, ctx.resources.pt_group(parity), &[]);
            c.set_pipeline(ctx.resources.pt_trace_pipeline.get_for(
                ctx.snapshot.ray_backend.uses_triangles(),
                ctx.resources.terrain_sdf_published,
            ));
            if let Some(native) = &ctx.resources.native_rt {
                c.set_bind_group(2, &native.group, &[]);
            }
            c.dispatch_workgroups(groups.0, groups.1, 1);
            drop(c);
            if resources.webray_profile.audit_export.is_some() {
                resources.webray_profile.capture_audit(ctx);
            }
        }
        // A separate storage scope publishes only this frame's freshly traced
        // samples. The previous bank was read above; no queue readback or stalls.
        if !pt_mode {
            if let Some(publisher) = &resources.transport_publisher {
                if publisher.is_enabled() {
                    publisher.publish(ctx);
                }
            }
        }
        // Денойз à-trous (порядок Unigine «денойз → temporal»): 4 итерации
        // шагами 1/2/4/8 при включённом флаге, одна identity-копия (sample→b)
        // при выключенном — resolve в обоих случаях читает filter_b. σ-вес
        // читает историю того же паритета, что и resolve.
        {
            let stamp = ctx.gpu_stamp_compute("pathtrace filter");
            let mut c = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pathtrace filter"),
                    timestamp_writes: stamp,
                });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_pipeline(&ctx.resources.pt_filter_pipeline);
            let iterations = if ctx.snapshot.pt_denoise_enabled {
                4
            } else {
                1
            };
            for i in 0..iterations {
                let group = if ctx.snapshot.pt_denoise_enabled {
                    ctx.resources.pt_filter_group(parity, i)
                } else {
                    ctx.resources.pt_filter_group(parity, 4)
                };
                c.set_bind_group(1, group, &[]);
                c.dispatch_workgroups(groups.0, groups.1, 1);
            }
        }
        {
            let stamp = match split_resolve {
                Some(reserved) => Some(reserved.begin(ctx)),
                None => ctx.gpu_stamp_compute("pathtrace resolve"),
            };
            let mut c = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pathtrace resolve"),
                    timestamp_writes: stamp,
                });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_bind_group(1, ctx.resources.pt_group(parity), &[]);
            c.set_pipeline(&ctx.resources.pt_resolve_pipeline);
            c.dispatch_workgroups(groups.0, groups.1, 1);
        }
        // Пост-полировка накопителя (этап B): pt_display → pol_a → pol_b
        // шагами 4/8 — дочищает остаточный шум сошедшегося кадра. Только при
        // включённом денойзе: композит/indirect_apply по тому же флагу
        // читают pol_b вместо pt_display.
        if ctx.snapshot.pt_denoise_enabled {
            let stamp = ctx.gpu_stamp_compute("pathtrace post");
            let mut c = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pathtrace post"),
                    timestamp_writes: stamp,
                });
            c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            c.set_pipeline(&ctx.resources.pt_post_pipeline);
            for i in 0..2 {
                c.set_bind_group(1, ctx.resources.pt_post_group(i), &[]);
                c.dispatch_workgroups(groups.0, groups.1, 1);
            }
        }
    }

    // Снимок глубины ДЛЯ СЛЕДУЮЩЕГО кадра: валидация «information lost» в
    // cs_resolve сравнивает глубину ПРОШЛОГО кадра в репроецированном пикселе
    // (иначе дисокклюзия за движущимся объектом не детектится — верификация
    // фазы 5g показала шлейф-призрак за прыгающим кубом). Копия в конце кадра:
    // после диспетчей здесь g_depth — глубина текущего кадра, к следующему
    // resolve'у она становится «прошлой». Копия безусловная: пока трассировщик
    // выключен (SSRTGI/Off), история глубины не застаивается.
    if tracer_active {
        if !pt_mode {
            ctx.side_effects.indirect_frame_sky =
                Some((ctx.frame_index, ctx.resources.sky_plan.source));
        }
        ctx.note_pass("depth history copy");
    }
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
    // Снимок материальной маски ДЛЯ СЛЕДУЮЩЕГО кадра: cs_resolve сверяет
    // id-хэш объекта принимающего пикселя с источником истории (чужой объект
    // = сброс — silhouette-ghost, который глубина+нормаль у контуров
    // пропускают). Копия безусловная — как глубина выше: история id не
    // застаивается при выключенном трейсере.
    ctx.encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &ctx.resources.rt.mask_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &ctx.resources.rt.pt_id_hist_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: ctx.resources.rt.size.0,
            height: ctx.resources.rt.size.1,
            depth_or_array_layers: 1,
        },
    );
}
