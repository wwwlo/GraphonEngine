//! `planar_shadow` — тени солнца внутри planar-отражения (план снятия
//! ограничений, Э4): собственный мини-CSM зеркальной камеры. Два каскада
//! по 1024² в верхнем ряду выделенного атласа 2048² (та же 2×2-тайловая
//! конвенция каскадного выбора марша — cascade_tile(k)); матрицы каскадов
//! и сплиты едут в зеркальном Frame-uniform'е (frame.csm/splits — пишет
//! prepare), шейдинг зеркала маршит по атласу вместо экранного shadow_vis
//! главной камеры (shading.wgsl, флаг debug_extra.z).
//!
//! Списки инстансов — СВОИ, на CPU в prepare (все кастеры меша с
//! cast_shadows, кап SHADOW_LIST_CAP на меш): cs_shadow_cull зеркальный
//! объём не обрабатывает, буфера куллера не трогаем. Границы v1:
//! тесселированные меши рисуются базовыми буферами (силуэт зеркальной
//! тени грубее главной), SG-бакеты в атлас зеркала не рисуются (вода и
//! графы не отбрасывают тень в отражение) — дефолтный материал срезает
//! альфу по material_tex, как в главном CSM.

use crate::shader_graph::SgCull;
use crate::snapshot::{InstanceSnapshot, SgFrameGraph};
use crate::stage::FrameContext;
use std::collections::BTreeMap;
use std::ops::Range;

// The planar camera is mirrored, but the mini-CSM itself has an ordinary
// light-view projection. Only a stock model's negative determinant reverses
// its front-face convention. SG retains its authored winding, like main CSM.
fn raster_group(
    inst: &InstanceSnapshot,
    graphs: &[SgFrameGraph],
    disable_sided_pbr: bool,
) -> usize {
    if inst.material.shader != 0 {
        return match graphs
            .iter()
            .find(|g| g.uid == inst.material.shader)
            .map(|g| g.graph.render_state.cull)
            .unwrap_or_default()
        {
            SgCull::Off => 0,
            SgCull::Back => 1,
            SgCull::Front => 2,
        };
    }
    if disable_sided_pbr {
        return 0;
    }
    let variant = crate::resources::stock_pbr_variant(inst);
    crate::resources::DEFAULT_PIPELINE_VARIANT - variant
}

const RASTER_STATES: [(SgCull, bool); 5] = [
    (SgCull::Off, false),
    (SgCull::Back, false),
    (SgCull::Front, false),
    (SgCull::Back, true),
    (SgCull::Front, true),
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PlanarShadowSpan {
    group: usize,
    section: Option<u32>,
    instances: Range<u32>,
}

pub(crate) struct PlanarShadowMembers {
    pub(crate) indices: Vec<u32>,
    spans: Vec<PlanarShadowSpan>,
    legacy: bool,
}

/// One bounded per-mesh list, shared by upload and encoding. Retain the
/// first SHADOW_LIST_CAP members just as the old mini-CSM did; there is no
/// extra allocation or truncation per new PSO. Off-only meshes stay on the
/// exact legacy draw, order and geometry path. For a mixed sectioned mesh,
/// draw the real section range to prevent another section's Off PSO from
/// casting both sides of the one-sided section's triangles.
pub(crate) fn members(
    instances: &[InstanceSnapshot],
    graphs: &[SgFrameGraph],
    mesh_capacity: usize,
    instance_capacity: usize,
    disable_sided_pbr: bool,
) -> BTreeMap<u32, PlanarShadowMembers> {
    let mut by_mesh = BTreeMap::<u32, Vec<(u32, usize, Option<u32>)>>::new();
    for (i, inst) in instances.iter().take(instance_capacity).enumerate() {
        if !inst.cast_shadows || !inst.material.base_pass || inst.mesh.0 as usize >= mesh_capacity {
            continue;
        }
        let mesh = by_mesh.entry(inst.mesh.0).or_default();
        if mesh.len() < crate::resources::SHADOW_LIST_CAP as usize {
            mesh.push((
                i as u32,
                raster_group(inst, graphs, disable_sided_pbr),
                inst.sectioned.then_some(inst.section),
            ));
        }
    }
    by_mesh
        .into_iter()
        .map(|(mesh, mut entries)| {
            let legacy = entries.iter().all(|&(_, group, _)| group == 0);
            let mut spans = Vec::new();
            if !legacy {
                entries.sort_by_key(|&(_, group, section)| (group, section));
                for (offset, &(_, group, section)) in entries.iter().enumerate() {
                    let offset = offset as u32;
                    match spans.last_mut() {
                        Some(PlanarShadowSpan {
                            group: prev_g,
                            section: prev_s,
                            instances,
                        }) if *prev_g == group && *prev_s == section => instances.end = offset + 1,
                        _ => spans.push(PlanarShadowSpan {
                            group,
                            section,
                            instances: offset..offset + 1,
                        }),
                    }
                }
            }
            (
                mesh,
                PlanarShadowMembers {
                    indices: entries.into_iter().map(|e| e.0).collect(),
                    spans,
                    legacy,
                },
            )
        })
        .collect()
}

pub fn run(ctx: &mut FrameContext) {
    let Some(slot) = ctx.resources.planar_frame_sizes.iter().position(Option::is_some) else {
        ctx.note_skip("no planar shadow receiver");
        return;
    };
    if ctx.resources.planar_slot_shadows[slot] == 0 {
        ctx.note_skip("first capture does not use mini-CSM");
        return;
    }
    super::planar::select_capture(ctx, slot);
    capture_shadows(ctx, slot);
}

/// The remaining mini-CSMs share the atlas in strict shadow->colour order.
pub(super) fn capture_shadows(ctx: &mut FrameContext, slot: usize) {
    let caster_meshes = members(
        &ctx.snapshot.instances,
        &ctx.snapshot.surface_graphs,
        ctx.resources.planar_shadow_mesh_capacity as usize,
        ctx.resources.instance_capacity as usize,
        ctx.resources.frame_disable_sided_pbr,
    );
    for cascade in 0..ctx.resources.planar_slot_shadows[slot] {
        let stamp = ctx.gpu_stamp(format!("planar shadow cascade {cascade}"));
        let load = if cascade == 0 {
            wgpu::LoadOp::Clear(1.0)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar shadow cascade"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &ctx.resources.planar_shadow_atlas_view,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        // Тайл каскада: верхний ряд 2×2-сетки марша (cascade_tile).
        let tile = crate::resources::PLANAR_SHADOW_TILE as f32;
        let x = (cascade % 2) as f32 * tile;
        let y = (cascade / 2) as f32 * tile;
        pass.set_viewport(x, y, tile, tile, 0.0, 1.0);
        pass.set_scissor_rect(
            x as u32,
            y as u32,
            crate::resources::PLANAR_SHADOW_TILE,
            crate::resources::PLANAR_SHADOW_TILE,
        );
        // Группа 1 — общая geometry (instances + cull-буфер; offset 0:
        // динамические offset'ы несёт группа 0 теневого лейаута).
        let (geometry, list_offset) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[list_offset]);
        let vp_group = &ctx.resources.planar_shadow_vp_groups[cascade];
        // Один дро на меш: свой список инстансов (CPU) и свой аргумент.
        // Меш вне плана кадра — без GPU-буферов (ленивая заливка): skip.
        for (&mesh_id, members) in &caster_meshes {
            let mesh_i = u64::from(mesh_id);
            let id = crate::mesh::MeshId(mesh_id);
            let Some(gpu) = ctx.resources.mesh_opt(id) else {
                continue;
            };
            let pso = if let Some(skin) = &gpu.skin_buffer {
                pass.set_vertex_buffer(1, skin.slice(..));
                &ctx.resources.shadow_skinned_pipeline
            } else {
                &ctx.resources.shadow_pipeline
            };
            // wgpu validates the required vertex slots at the draw.
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(
                0,
                vp_group,
                &[
                    mesh_id * crate::resources::UNIFORM_SLOT_BYTES as u32,
                    mesh_id * crate::resources::PLANAR_SHADOW_LIST_STRIDE as u32,
                ],
            );
            if members.legacy {
                pass.set_pipeline(pso.select(SgCull::Off, false));
                pass.draw_indexed_indirect(&ctx.resources.planar_shadow_args, mesh_i * 32);
                continue;
            }
            let asset = ctx.snapshot.meshes.asset(id);
            for span in &members.spans {
                // The old mini-CSM was already a stock-material approximation
                // (even for SG). Keep its shadow shader but use the actual
                // base triangle and material coverage for every sided span.
                let range = ctx
                    .resources
                    .deformable_gpu
                    .draw_range(id, span.section.map(|s| s as usize))
                    .or_else(|| {
                        if let Some(section) = span.section {
                            asset.lod_absolute_surface_range(0, section as usize)
                        } else {
                            asset.lod_absolute_range(0)
                        }
                    });
                let Some((first, count)) = range else {
                    continue;
                };
                let Some(end) = first.checked_add(count) else {
                    continue;
                };
                if end as u64 > gpu.index_buffer.size() / 4 {
                    continue;
                }
                let (cull, reversed) = RASTER_STATES[span.group];
                pass.set_pipeline(pso.select(cull, reversed));
                pass.draw_indexed(first..end, 0, span.instances.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mesh::MeshId, snapshot::MaterialSnapshot};
    use glam::{Mat4, Vec3};

    fn caster(cull: SgCull, scale: Vec3, section: Option<u32>) -> InstanceSnapshot {
        let model = Mat4::from_scale(scale);
        InstanceSnapshot {
            mesh: MeshId(0),
            model,
            prev_model: model,
            material: MaterialSnapshot {
                cull,
                ..Default::default()
            },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: section.unwrap_or_default(),
            sectioned: section.is_some(),
            object_id: 0,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        }
    }

    #[test]
    fn mixed_cull_and_handedness_spans_share_the_uploaded_list() {
        let regular = Vec3::ONE;
        let mirrored = Vec3::new(-1., 1., 1.);
        let scene = [
            caster(SgCull::Back, regular, Some(1)),
            caster(SgCull::Off, regular, Some(0)),
            caster(SgCull::Back, mirrored, None),
            caster(SgCull::Front, regular, None),
            caster(SgCull::Back, regular, Some(1)),
            caster(SgCull::Front, mirrored, None),
            caster(SgCull::Back, Vec3::new(0., 1., 1.), Some(0)),
        ];
        let plan = members(&scene, &[], 1, scene.len(), false);
        let mesh = &plan[&0];
        assert!(!mesh.legacy);
        assert_eq!(mesh.indices, [1, 6, 0, 4, 3, 2, 5]);
        assert_eq!(
            mesh.spans,
            [
                PlanarShadowSpan {
                    group: 0,
                    section: Some(0),
                    instances: 0..2
                },
                PlanarShadowSpan {
                    group: 1,
                    section: Some(1),
                    instances: 2..4
                },
                PlanarShadowSpan {
                    group: 2,
                    section: None,
                    instances: 4..5
                },
                PlanarShadowSpan {
                    group: 3,
                    section: None,
                    instances: 5..6
                },
                PlanarShadowSpan {
                    group: 4,
                    section: None,
                    instances: 6..7
                },
            ]
        );
        let budget_fallback = members(&scene, &[], 1, scene.len(), true);
        assert!(budget_fallback[&0].legacy);
        assert_eq!(
            budget_fallback[&0].indices,
            (0..scene.len() as u32).collect::<Vec<_>>()
        );
        // Mirrored reflection camera does not invert shadow light view.
        assert_eq!(RASTER_STATES[1], (SgCull::Back, false));
        assert_eq!(RASTER_STATES[3], (SgCull::Back, true));
    }

    #[test]
    fn legacy_off_order_and_historical_capacity_are_unchanged() {
        let mut scene = vec![caster(SgCull::Off, Vec3::ONE, None); 140];
        scene[2].cast_shadows = false;
        scene[5].material.base_pass = false;
        scene[9].mesh = MeshId(1);
        let plan = members(&scene, &[], 1, scene.len(), false);
        let mesh = &plan[&0];
        assert!(mesh.legacy);
        assert!(mesh.spans.is_empty());
        let expected = (0..scene.len() as u32)
            .filter(|&i| i != 2 && i != 5 && i != 9)
            .take(crate::resources::SHADOW_LIST_CAP as usize)
            .collect::<Vec<_>>();
        assert_eq!(mesh.indices, expected);
        let capped = members(&scene, &[], 1, 10, false);
        assert_eq!(capped[&0].indices, [0, 1, 3, 4, 6, 7, 8]);
    }
}
