//! Стадии `material_passes_*`: исполнение pass-list многопроходных
//! материалов. Каждый pass — отдельный render pass с собственными color/
//! depth/stencil вложениями. Geometry-проходы повторяют mesh-инстансы,
//! fullscreen-проходы выполняют один полноэкранный треугольник на материал.

use crate::material_pass::{MaterialPassLayout, PassExecution, PassPhase, PassTarget};
use crate::resources::{FrameResources, MaterialPassDraw, MaterialPassVariant};
use crate::stage::FrameContext;

fn target_view<'a>(
    resources: &'a FrameResources,
    target: &PassTarget,
) -> Option<&'a wgpu::TextureView> {
    use crate::material_pass::FrameTarget;
    match target {
        PassTarget::Frame(t) => Some(match t {
            FrameTarget::Gbuffer0 => &resources.rt.gbuffer0,
            FrameTarget::Gbuffer1 => &resources.rt.gbuffer1,
            FrameTarget::Gbuffer2 => &resources.rt.gbuffer2,
            FrameTarget::LightBuffer => &resources.rt.light_buffer,
            FrameTarget::GiApplied => &resources.rt.gi_applied_mips[0],
            FrameTarget::Fogged => &resources.rt.fogged,
            FrameTarget::Depth => &resources.rt.depth,
            FrameTarget::DepthFade => &resources.rt.depth_fade,
            FrameTarget::DepthMerged => &resources.rt.depth_merged,
            FrameTarget::Velocity => &resources.rt.velocity,
            FrameTarget::Mask => &resources.rt.mask,
        }),
        PassTarget::Custom { owner, name } => resources
            .material_targets
            .get(&(*owner, name.clone()))
            .map(|t| &t.view),
    }
}

fn phase_passes(ctx: &FrameContext<'_>, phase: PassPhase) -> Vec<usize> {
    order_phase_passes(
        &ctx.resources.material_pass_variants,
        &ctx.resources.material_pass_draws,
        phase,
    )
}

fn order_phase_passes(
    variants: &[MaterialPassVariant],
    draws: &[MaterialPassDraw],
    phase: PassPhase,
) -> Vec<usize> {
    let mut nodes: Vec<usize> = draws
        .iter()
        .filter(|d| {
            variants
                .get(d.variant)
                .is_some_and(|v| v.phase == phase && v.error.is_none())
        })
        .map(|d| d.variant)
        .collect();
    // Канонический порядок не зависит от тёплого кэша: uid материала,
    // актуальный ordinal из pass-list, затем индекс как детерминированный
    // tie-break для некорректных дублей.
    nodes.sort_by_key(|&vi| {
        let v = &variants[vi];
        (v.material_uid, v.order, vi)
    });
    nodes.dedup();
    if nodes.len() < 2 {
        return nodes;
    }
    use std::collections::{BTreeSet, HashMap};
    let mut key_of: HashMap<(u64, String), usize> = HashMap::new();
    for &vi in &nodes {
        let v = &variants[vi];
        key_of.insert((v.material_uid, v.pass_name.clone()), vi);
    }
    let mut deps: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut rev: HashMap<usize, Vec<usize>> = HashMap::new();
    for &vi in &nodes {
        let v = &variants[vi];
        let mut add = |from: usize, to: usize| {
            if from == to || rev.get(&from).is_some_and(|v| v.contains(&to)) {
                return;
            }
            deps.entry(to).or_default().push(from);
            rev.entry(from).or_default().push(to);
        };
        for after in &v.after {
            let key = match after.split_once('/') {
                Some((uid, name)) => uid.parse::<u64>().ok().map(|uid| (uid, name.to_string())),
                None => Some((v.material_uid, after.clone())),
            };
            if let Some(from) = key.and_then(|k| key_of.get(&k).copied()) {
                add(from, vi);
            }
        }
        // Внутри одного материала pass-list упорядочен: актуальный ordinal
        // задаёт неявную цепочку (последний pass видит предыдущие).
        for &other in &nodes {
            let ov = &variants[other];
            if ov.material_uid == v.material_uid && ov.order < v.order {
                add(other, vi);
            }
        }
        // Чтение custom/frame target'а, который пишет другой проход этой же
        // фазы, задаёт зависимость автоматически: даже забытый `after` не
        // оставит читатель перед писателем.
        for read in &v.layout.reads {
            for &other in &nodes {
                if other == vi {
                    continue;
                }
                let w = &variants[other];
                let writes = w.layout.colors.iter().any(|c| c.target == read.target)
                    || w.layout
                        .depth
                        .as_ref()
                        .is_some_and(|d| d.target == read.target && d.write);
                if writes {
                    add(other, vi);
                }
            }
        }
    }
    let ready_key = |vi: usize| {
        let v = &variants[vi];
        (v.material_uid, v.order, vi)
    };
    let mut ready: BTreeSet<(u64, usize, usize)> = nodes
        .iter()
        .copied()
        .filter(|n| deps.get(n).is_none_or(Vec::is_empty))
        .map(ready_key)
        .collect();
    let mut out = Vec::with_capacity(nodes.len());
    while let Some(&key) = ready.iter().next() {
        ready.remove(&key);
        let vi = key.2;
        out.push(vi);
        for &next in rev.get(&vi).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(list) = deps.get_mut(&next) {
                if let Some(pos) = list.iter().position(|d| *d == vi) {
                    list.remove(pos);
                }
                if list.is_empty() {
                    ready.insert(ready_key(next));
                }
            }
        }
    }
    if out.len() != nodes.len() {
        log::warn!(
            "MaterialPass: цикл after среди {:?} — порядок откатан к каноническому",
            phase
        );
        return nodes;
    }
    out
}

pub fn run_pre_light(ctx: &mut FrameContext<'_>) {
    run_phase(ctx, PassPhase::PreLighting);
}

pub fn run_post_light(ctx: &mut FrameContext<'_>) {
    run_phase(ctx, PassPhase::PostLighting);
}

pub fn run_post_fog(ctx: &mut FrameContext<'_>) {
    run_phase(ctx, PassPhase::PostFogging);
}

fn run_phase(ctx: &mut FrameContext<'_>, phase: PassPhase) {
    if ctx.snapshot.debug_view == crate::debug_view::DebugView::PathTrace {
        ctx.note_skip("PathTrace");
        return;
    }
    if super::gbuffer::override_mode(ctx.snapshot.debug_view.mode()) {
        ctx.note_skip("material-override");
        return;
    }
    let variants = phase_passes(ctx, phase);
    if variants.is_empty() {
        ctx.note_skip("нет material passes");
        return;
    }
    for vi in variants {
        run_variant(ctx, vi);
    }
}

fn run_variant(ctx: &mut FrameContext<'_>, vi: usize) {
    let Some(variant) = ctx.resources.material_pass_variants.get(vi) else {
        return;
    };
    let Some(pipe) = &variant.pipeline else {
        return;
    };
    let layout = &variant.layout;
    let Some(read_group) = ctx.resources.material_pass_groups.get(vi) else {
        return;
    };
    // Внешний material target не аллоцирован (его .gmat не виден в кадре):
    // группа чтения не собралась. Пропуск лучше MissingBindGroup-паники;
    // диагностику даёт лог ensure_material_pass_variants/build groups.
    if !layout.reads.is_empty() && read_group.is_none() {
        log::warn!(
            "MaterialPass uid {} пасс «{}»: нет bind group чтения — пропуск",
            variant.material_uid,
            variant.pass_name
        );
        return;
    }
    let stamp = ctx.gpu_stamp(format!("material pass {}", variant.shader));
    let mut colors: Vec<Option<wgpu::RenderPassColorAttachment<'_>>> = Vec::new();
    for c in &layout.colors {
        let Some(view) = target_view(ctx.resources, &c.target) else {
            return;
        };
        colors.push(Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: c.load,
                store: c.store,
            },
            depth_slice: None,
        }));
    }
    let depth = layout.depth.as_ref().and_then(|d| {
        let view = target_view(ctx.resources, &d.target)?;
        let depth_ops = (d.write || matches!(d.target, PassTarget::Custom { .. })).then_some(
            wgpu::Operations {
                load: d.load,
                store: d.store,
            },
        );
        let stencil_ops = d.stencil.as_ref().map(|_| wgpu::Operations {
            load: match d.load {
                wgpu::LoadOp::Clear(_) | wgpu::LoadOp::DontCare(_) => wgpu::LoadOp::Clear(0),
                wgpu::LoadOp::Load => wgpu::LoadOp::Load,
            },
            store: wgpu::StoreOp::Store,
        });
        Some(wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops,
            stencil_ops,
        })
    });
    if colors.is_empty() && depth.is_none() {
        return;
    }
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("material pass"),
        color_attachments: &colors,
        depth_stencil_attachment: depth,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    if let Some(d) = layout.depth.as_ref().filter(|d| d.stencil.is_some()) {
        pass.set_stencil_reference(d.reference);
    }

    match layout.execution {
        PassExecution::Geometry => {
            let Some(pipe_skinned) = &variant.pipeline_skinned else {
                return;
            };
            for gd in ctx
                .resources
                .material_pass_draws
                .iter()
                .filter(|d| d.variant == vi)
            {
                draw_one(
                    &mut pass,
                    ctx.resources,
                    gd,
                    layout,
                    pipe,
                    pipe_skinned,
                    read_group,
                );
            }
        }
        PassExecution::Fullscreen => {
            let Some(gd) = ctx
                .resources
                .material_pass_draws
                .iter()
                .find(|d| d.variant == vi)
            else {
                return;
            };
            draw_fullscreen(&mut pass, ctx.resources, gd, pipe, read_group);
        }
    }
}

fn draw_one<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    resources: &'a FrameResources,
    gd: &MaterialPassDraw,
    _layout: &MaterialPassLayout,
    pipe: &'a wgpu::RenderPipeline,
    pipe_skinned: &'a wgpu::RenderPipeline,
    read_group: &'a Option<wgpu::BindGroup>,
) {
    let gpu = resources.mesh(crate::mesh::MeshId(gd.mesh));
    let tess = (gd.lod == 0)
        .then(|| resources.tess_state(crate::mesh::MeshId(gd.mesh)))
        .flatten();
    match (&gpu.skin_buffer, tess) {
        (Some(skin), _) => {
            pass.set_pipeline(pipe_skinned);
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_vertex_buffer(1, skin.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        }
        (None, Some(st)) => {
            pass.set_pipeline(pipe);
            let (vb, ib) = if st.stage2_active {
                (
                    st.vertex_buffer2
                        .as_ref()
                        .expect("stage2_active — буферы есть"),
                    st.index_buffer2
                        .as_ref()
                        .expect("stage2_active — буферы есть"),
                )
            } else {
                (&st.vertex_buffer, &st.index_buffer)
            };
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
        }
        (None, None) => {
            pass.set_pipeline(pipe);
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        }
    }
    pass.set_bind_group(
        1,
        resources.geometry_sg(),
        &[
            resources.material_pass_camera_offset(gd),
            gd.params_offset,
        ],
    );
    if let Some(group) = read_group {
        pass.set_bind_group(2, group, &[]);
    }
    resources.draw_material_pass(pass, gd);
}

fn draw_fullscreen<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    resources: &'a FrameResources,
    gd: &MaterialPassDraw,
    pipe: &'a wgpu::RenderPipeline,
    read_group: &'a Option<wgpu::BindGroup>,
) {
    pass.set_pipeline(pipe);
    pass.set_bind_group(
        1,
        resources.geometry_sg(),
        &[gd.byte_offset, gd.params_offset],
    );
    if let Some(group) = read_group {
        pass.set_bind_group(2, group, &[]);
    }
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(material_uid: u64, order: usize, name: &str) -> MaterialPassVariant {
        MaterialPassVariant {
            shader: 1,
            material_uid,
            pass_name: name.into(),
            order,
            after: Vec::new(),
            phase: PassPhase::PostLighting,
            layout: MaterialPassLayout::default(),
            pipeline: None,
            pipeline_skinned: None,
            read_bgl: None,
            error: None,
        }
    }

    fn draw(variant: usize) -> MaterialPassDraw {
        MaterialPassDraw {
            variant,
            mesh: 0,
            byte_offset: 0,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3,
            lod: 0,
            depth: 0.0,
            camera_slot: None,
        }
    }

    #[test]
    fn pass_list_order_is_independent_of_cached_variant_indices() {
        // Индексы остались от старого A,B, а актуальный snapshot уже B,A.
        let variants = vec![variant(7, 1, "A"), variant(7, 0, "B")];
        let draws = vec![draw(0), draw(1)];
        assert_eq!(
            order_phase_passes(&variants, &draws, PassPhase::PostLighting),
            vec![1, 0]
        );
    }
}
