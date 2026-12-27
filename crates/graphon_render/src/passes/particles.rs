//! `particles` — глобально отсортированные билборды всех партикл-систем.
//!
//! CPU пишет записи back-to-front, каждая запись адресует параметры своей
//! системы. Alpha и additive рисуются одним instanced-draw с premultiplied
//! blending: additive возвращает alpha=0. Depth/velocity по умолчанию read-only;
//! opt-in systems используют cutout depth и prev-clip motion pipelines.
//!
//! `particles_distortion` идёт после volumetric_fog и до стекла. Сначала
//! `fogged` копируется в `scene_color`, затем hot-air читает копию и пишет
//! `fogged`: чтения собственного attachment нет. После post-fog стадия
//! `forward_scene_color_pyramid` снимает отдельный окончательный HDR grab
//! для преломления стекла; стекло не сэмплирует свой color attachment.

use crate::debug_view::DebugView;
use crate::snapshot::{ParticleFrame, ParticleMode, PARTICLE_RECORD_FLOATS};
use crate::stage::FrameContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParticleRun {
    pub(crate) first: u32,
    pub(crate) end: u32,
    pub(crate) system: u32,
}

/// Непрерывные runs в глобальном back-to-front массиве. Группировать записи
/// по материалу нельзя: это меняет порядок прозрачных частиц разных систем.
pub(crate) fn sorted_particle_runs(
    frame: &ParticleFrame,
    mode: Option<ParticleMode>,
) -> Vec<ParticleRun> {
    let mut runs = Vec::new();
    let mut current: Option<ParticleRun> = None;
    for (i, record) in frame
        .records
        .chunks_exact(PARTICLE_RECORD_FLOATS)
        .enumerate()
    {
        let system = record[13] as u32;
        let visible = frame.draws.get(system as usize).is_some_and(|d| {
            d.visible
                && d.count > 0
                && match mode {
                    Some(mode) => d.mode == mode,
                    None => d.mode != ParticleMode::Distortion,
                }
        });
        if !visible {
            if let Some(run) = current.take() {
                runs.push(run);
            }
            continue;
        }
        match current.as_mut() {
            Some(run) if run.system == system && run.end as usize == i => run.end += 1,
            _ => {
                if let Some(run) = current.replace(ParticleRun {
                    first: i as u32,
                    end: i as u32 + 1,
                    system,
                }) {
                    runs.push(run);
                }
            }
        }
    }
    if let Some(run) = current {
        runs.push(run);
    }
    runs
}

fn record_count(ctx: &FrameContext) -> u32 {
    (ctx.snapshot.particles.records.len() / PARTICLE_RECORD_FLOATS) as u32
}

/// Caster-runs теневых пассов: те же непрерывные runs глобального порядка
/// (видимые, не-Distortion), отфильтрованные флагом cast_shadows системы.
/// Порядок записей (и глобальная color-сортировка) не меняется.
pub(crate) fn particle_caster_runs(frame: &ParticleFrame) -> Vec<ParticleRun> {
    sorted_particle_runs(frame, None)
        .into_iter()
        .filter(|run| {
            frame
                .draws
                .get(run.system as usize)
                .is_some_and(|d| d.cast_shadows)
        })
        .collect()
}

/// Нужна ли теням текущего кадра свежая main-camera depth для DepthFade.
/// Проверяем только реально видимые cast_shadows-системы: наличие других
/// particle-графов в кэше не должно принудительно включать Z-prepass.
pub(crate) fn shadow_depth_fade_required(ctx: &FrameContext) -> bool {
    if !ctx.snapshot.particles_enabled {
        return false;
    }
    ctx.snapshot.particles.draws.iter().any(|draw| {
        draw.visible
            && draw.count > 0
            && draw.cast_shadows
            && draw.mode != ParticleMode::Distortion
            && draw.shader != 0
            && ctx
                .resources
                .particle_shadow_uses_depth_fade(draw.shader, draw.sg_statics_key)
    })
}

/// Particle casters в теневой пасс (CSM или грань точечного): рисуются
/// после mesh/SG-бакетов, группа 0 — shadow_sg_vp(vp_index) с offset своего
/// point-light (CSM — 0), группа 1 — particle_group (records/systems/SG).
/// Без графовых пайплайнов все runs идут built-in пайплайном кадра; графовые
/// системы — своими теневыми пайплайнами, ошибка компиляции которых даёт
/// built-in fallback (ParticleVariant::shadow = None).
pub(crate) fn draw_particle_casters(
    resources: &crate::resources::FrameResources,
    pass: &mut wgpu::RenderPass<'_>,
    particles: &ParticleFrame,
    vp_index: usize,
    point: bool,
) {
    let runs = particle_caster_runs(particles);
    if runs.is_empty() {
        return;
    }
    pass.set_vertex_buffer(0, resources.particle_quad().slice(..));
    let sel_offset = if point {
        resources.point_face_offset(vp_index - crate::draw_list::SHADOW_CASCADES, 0)
    } else {
        0
    };
    pass.set_bind_group(0, resources.shadow_sg_vp(vp_index), &[sel_offset, 0]);
    let builtin = if point {
        resources.particle_shadow_point_pipeline()
    } else {
        resources.particle_shadow_pipeline()
    };
    let has_graph = runs.iter().any(|run| {
        particles.draws.get(run.system as usize).is_some_and(|d| {
            d.shader != 0
                && resources
                    .particle_variant_shadow_pipeline(d.shader, d.sg_statics_key, point)
                    .is_some()
        })
    });
    if !has_graph {
        pass.set_pipeline(builtin);
        pass.set_bind_group(1, resources.particle_group(), &[0]);
        for run in &runs {
            pass.draw(0..6, run.first..run.end);
        }
        return;
    }
    for run in &runs {
        let Some(draw) = particles.draws.get(run.system as usize) else {
            continue;
        };
        let graph_pipeline = (draw.shader != 0)
            .then(|| {
                resources.particle_variant_shadow_pipeline(draw.shader, draw.sg_statics_key, point)
            })
            .flatten();
        let (pipeline, params_offset) = match graph_pipeline {
            Some(pipeline) => (
                pipeline,
                crate::resources::sg_params_page_offset(
                    crate::resources::SG_PARTICLE_PARAM_BASE + run.system as usize,
                ),
            ),
            None => (builtin, 0),
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, resources.particle_group(), &[params_offset]);
        pass.draw(0..6, run.first..run.end);
    }
}

fn has_visible_mode(ctx: &FrameContext, mode: Option<ParticleMode>) -> bool {
    ctx.snapshot.particles.draws.iter().any(|d| {
        d.visible
            && d.count > 0
            && match mode {
                Some(mode) => d.mode == mode,
                None => d.mode != ParticleMode::Distortion,
            }
    })
}

/// Only consume the particle depth copy in a frame that actually writes it.
pub(crate) fn writes_air_depth(s: &crate::snapshot::RenderSnapshot) -> bool {
    s.sky_source.atmosphere().is_some()
        && s.debug_view != DebugView::PathTrace
        && s.particles_enabled
        && s.particles.records.len() >= PARTICLE_RECORD_FLOATS
        && s.particles
            .draws
            .iter()
            .any(|d| d.visible && d.count > 0 && (d.depth_write || d.alpha_hashed))
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.particles_enabled {
        ctx.note_skip("PathTrace или частицы выключены");
        return;
    }
    let count = record_count(ctx);
    let has_visible = ctx
        .snapshot
        .particles
        .draws
        .iter()
        .any(|d| d.visible && d.count > 0);
    if count == 0 || !has_visible {
        ctx.note_skip("нет видимых частиц");
        return;
    }
    // Independent depth copies: soft/DepthFade sample the opaque snapshot,
    // while depth-writing particle color pipelines use a separate writable
    // test surface. OpaqueDepth must remain GBuffer-matched after particles.
    // Выполняется
    // и для distortion-only кадров — volumetric_fog глубину не меняет.
    {
        let rt = &ctx.resources.rt;
        ctx.note_pass("particle scene depth copy");
        let size = wgpu::Extent3d {
            width: rt.size.0.max(1),
            height: rt.size.1.max(1),
            depth_or_array_layers: 1,
        };
        ctx.encoder.copy_texture_to_texture(
            rt.depth_tex.as_image_copy(),
            rt.depth_fade_tex.as_image_copy(),
            size,
        );
        ctx.encoder.copy_texture_to_texture(
            rt.depth_tex.as_image_copy(),
            rt.particle_depth_test_tex.as_image_copy(),
            size,
        );
    }
    if !has_visible_mode(ctx, None) {
        ctx.note_skip("нет видимых цветных частиц");
        return;
    }
    let stamp = ctx.gpu_stamp("particles premultiplied");
    let needs_runs = ctx
        .snapshot
        .particles
        .draws
        .iter()
        .any(|d| d.shader != 0 || d.depth_write || d.motion_vectors || d.alpha_hashed);
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("particles premultiplied"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gi_applied_mips[0],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.particle_depth_test,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
    if !needs_runs {
        // Быстрый путь без графов и дополнительных targets: один instanced draw.
        pass.set_pipeline(&ctx.resources.particle_pipeline);
        pass.set_bind_group(1, ctx.resources.particle_group(), &[0]);
        pass.draw(0..6, 0..count);
        return;
    }
    for run in sorted_particle_runs(&ctx.snapshot.particles, None) {
        let Some(draw) = ctx.snapshot.particles.draws.get(run.system as usize) else {
            continue;
        };
        let graph_pipeline = (draw.shader != 0)
            .then(|| {
                ctx.resources.particle_variant_pipeline(
                    draw.shader,
                    draw.sg_statics_key,
                    draw.depth_write,
                    draw.motion_vectors,
                    draw.alpha_hashed,
                )
            })
            .flatten();
        let builtin = if draw.alpha_hashed {
            &ctx.resources.particle_hashed_pipeline
        } else {
            match (draw.depth_write, draw.motion_vectors) {
                (false, false) => &ctx.resources.particle_pipeline,
                (true, false) => &ctx.resources.particle_depth_pipeline,
                (false, true) => &ctx.resources.particle_motion_pipeline,
                (true, true) => &ctx.resources.particle_depth_motion_pipeline,
            }
        };
        let (pipeline, params_offset) = match graph_pipeline {
            Some(pipeline) => (
                pipeline,
                crate::resources::sg_params_page_offset(
                    crate::resources::SG_PARTICLE_PARAM_BASE + run.system as usize,
                ),
            ),
            None => (builtin, 0),
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, ctx.resources.particle_group(), &[params_offset]);
        pass.draw(0..6, run.first..run.end);
    }
    drop(pass);
    run_merged_depth(ctx);
}

/// Cutout particle depth is part of TransparentDepth, not OpaqueDepth or
/// CompositeDepth. The subsequent composite_depth_late stage republishes
/// min(opaque, glass+cutout particles) before fog/DoF.
fn run_merged_depth(ctx: &mut FrameContext) {
    let runs: Vec<ParticleRun> = sorted_particle_runs(&ctx.snapshot.particles, None)
        .into_iter()
        .filter(|run| {
            ctx.snapshot
                .particles
                .draws
                .get(run.system as usize)
                .is_some_and(|d| d.depth_write)
        })
        .collect();
    if runs.is_empty() {
        return;
    }
    let stamp = ctx.gpu_stamp("particles transparent depth");
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("particles transparent depth"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &ctx.resources.rt.depth_transparent,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
    for run in runs {
        let Some(draw) = ctx.snapshot.particles.draws.get(run.system as usize) else {
            continue;
        };
        let graph_pipeline = (draw.shader != 0)
            .then(|| {
                ctx.resources
                    .particle_variant_merged_depth_pipeline(draw.shader, draw.sg_statics_key)
            })
            .flatten();
        let (pipeline, params_offset) = match graph_pipeline {
            Some(pipeline) => (
                pipeline,
                crate::resources::sg_params_page_offset(
                    crate::resources::SG_PARTICLE_PARAM_BASE + run.system as usize,
                ),
            ),
            None => (&ctx.resources.particle_merged_depth_pipeline, 0),
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, ctx.resources.particle_group(), &[params_offset]);
        pass.draw(0..6, run.first..run.end);
    }
}

pub fn run_distortion(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.particles_enabled {
        ctx.note_skip("PathTrace или частицы выключены");
        return;
    }
    let count = record_count(ctx);
    if count == 0 || !has_visible_mode(ctx, Some(ParticleMode::Distortion)) {
        ctx.note_skip("нет видимых distortion-частиц");
        return;
    }

    // Grab before distortion writes fogged. The later
    // forward_scene_color_pyramid refreshes the immutable scene-color
    // snapshot after the distortion and all post-fog material passes.
    let stamp = ctx.gpu_stamp("particles distortion grab");
    let rt = &ctx.resources.rt;
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("particles distortion grab"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.scene_color_mips[0],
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
        copy.set_pipeline(&ctx.resources.scene_color_copy_pipeline);
        copy.set_bind_group(0, ctx.resources.frame_group(), &[]);
        copy.set_bind_group(1, ctx.resources.scene_color_copy_group(), &[]);
        copy.draw(0..3, 0..1);
    }

    let stamp = ctx.gpu_stamp("particles distortion");
    let has_graph = ctx
        .snapshot
        .particles
        .draws
        .iter()
        .any(|d| d.mode == ParticleMode::Distortion && d.shader != 0);
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("particles distortion"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.fogged,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
    if !has_graph {
        pass.set_pipeline(&ctx.resources.particle_distortion_pipeline);
        pass.set_bind_group(1, ctx.resources.particle_group(), &[0]);
        pass.draw(0..6, 0..count);
        return;
    }
    for run in sorted_particle_runs(&ctx.snapshot.particles, Some(ParticleMode::Distortion)) {
        let Some(draw) = ctx.snapshot.particles.draws.get(run.system as usize) else {
            continue;
        };
        let graph_pipeline = (draw.shader != 0)
            .then(|| {
                ctx.resources
                    .particle_variant_distortion_pipeline(draw.shader, draw.sg_statics_key)
            })
            .flatten();
        let (pipeline, params_offset) = match graph_pipeline {
            Some(pipeline) => (
                pipeline,
                crate::resources::sg_params_page_offset(
                    crate::resources::SG_PARTICLE_PARAM_BASE + run.system as usize,
                ),
            ),
            None => (&ctx.resources.particle_distortion_pipeline, 0),
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, ctx.resources.particle_group(), &[params_offset]);
        pass.draw(0..6, run.first..run.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::ParticleDraw;

    fn draw(system: u32, mode: ParticleMode) -> ParticleDraw {
        ParticleDraw {
            system,
            count: 1,
            texture_layer: 0,
            normal_layer: 0,
            flow_layer: 0,
            distortion_layer: 0,
            mode,
            soft: 0.0,
            flipbook_tiles: [1, 1],
            normal_strength: 0.0,
            flow_strength: 0.0,
            distortion_strength: 0.0,
            depth_write: false,
            cast_shadows: false,
            motion_vectors: false,
            alpha_hashed: false,
            alpha_cutoff: 0.5,
            shader: 0,
            sg_params_key: 0,
            sg_statics_key: 0,
            visible: true,
        }
    }

    fn record(system: u32) -> [f32; PARTICLE_RECORD_FLOATS] {
        let mut record = [0.0; PARTICLE_RECORD_FLOATS];
        record[13] = system as f32;
        record
    }

    #[test]
    fn particle_runs_preserve_global_order_and_skip_other_passes() {
        let systems = [0, 1, 0, 2, 1];
        let frame = ParticleFrame {
            records: systems.into_iter().flat_map(record).collect(),
            draws: vec![
                draw(0, ParticleMode::Alpha),
                draw(1, ParticleMode::Additive),
                draw(2, ParticleMode::Distortion),
            ],
        };
        assert_eq!(
            sorted_particle_runs(&frame, None),
            vec![
                ParticleRun {
                    first: 0,
                    end: 1,
                    system: 0,
                },
                ParticleRun {
                    first: 1,
                    end: 2,
                    system: 1,
                },
                ParticleRun {
                    first: 2,
                    end: 3,
                    system: 0,
                },
                ParticleRun {
                    first: 4,
                    end: 5,
                    system: 1,
                },
            ]
        );
        assert_eq!(
            sorted_particle_runs(&frame, Some(ParticleMode::Distortion)),
            vec![ParticleRun {
                first: 3,
                end: 4,
                system: 2,
            }]
        );
    }

    #[test]
    fn particle_runs_split_at_hidden_system() {
        let frame = ParticleFrame {
            records: [0, 1, 0].into_iter().flat_map(record).collect(),
            draws: vec![
                draw(0, ParticleMode::Alpha),
                ParticleDraw {
                    visible: false,
                    ..draw(1, ParticleMode::Alpha)
                },
            ],
        };
        assert_eq!(
            sorted_particle_runs(&frame, None),
            vec![
                ParticleRun {
                    first: 0,
                    end: 1,
                    system: 0,
                },
                ParticleRun {
                    first: 2,
                    end: 3,
                    system: 0,
                },
            ]
        );
    }

    /// Теневые пассы берут только cast_shadows-системы и не-разрушение
    /// порядка: Distortion и не-кастеры выпадают целиком, runs кастера
    /// остаются непрерывными отрезками глобального массива.
    #[test]
    fn particle_caster_runs_filter_cast_shadows_and_distortion() {
        let caster = |mode| ParticleDraw {
            cast_shadows: true,
            ..draw(0, mode)
        };
        let frame = ParticleFrame {
            records: [0, 1, 2, 3].into_iter().flat_map(record).collect(),
            draws: vec![
                caster(ParticleMode::Alpha),
                draw(1, ParticleMode::Alpha),
                caster(ParticleMode::Distortion),
                ParticleDraw {
                    visible: false,
                    ..ParticleDraw {
                        cast_shadows: true,
                        ..draw(3, ParticleMode::Alpha)
                    }
                },
            ],
        };
        // Запись 3 — система 3 с cast_shadows, но система невидима; запись 2
        // — Distortion; запись 1 — не-кастер. Остаётся только first run.
        assert_eq!(
            particle_caster_runs(&frame),
            vec![ParticleRun {
                first: 0,
                end: 1,
                system: 0,
            }]
        );
        assert!(particle_caster_runs(&ParticleFrame {
            records: Vec::new(),
            draws: vec![caster(ParticleMode::Alpha)],
        })
        .is_empty());
    }
}
