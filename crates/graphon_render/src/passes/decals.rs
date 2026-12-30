//! Deferred decals: sample scene depth and blend into copies of GBuffer and mask.
//! Non-overlapping screen tiles compose all candidate projectors in one fragment.

use crate::snapshot::{DecalSnapshot, MAX_DECALS};
use crate::stage::FrameContext;
use glam::{Mat4, Vec2, Vec3};

/// Must match the tile dimensions in decal.wgsl.
pub(crate) const TILE_SIZE: u32 = 32;
pub(crate) const TILE_WORDS: usize = MAX_DECALS.div_ceil(32);

pub(crate) fn tile_grid(size: (u32, u32)) -> (u32, u32) {
    (
        size.0.max(1).div_ceil(TILE_SIZE),
        size.1.max(1).div_ceil(TILE_SIZE),
    )
}

/// Conservative inclusive tile bounds. Project with the exact frame matrix;
/// near-plane crossings fall back to the full screen instead of losing pixels.
fn projector_tiles(model: Mat4, view_proj: Mat4, size: (u32, u32)) -> Option<([u32; 2], [u32; 2])> {
    let (cols, rows) = tile_grid(size);
    let extent = Vec2::new(size.0.max(1) as f32, size.1.max(1) as f32);
    let transform = view_proj * model;
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = Vec2::splat(f32::NEG_INFINITY);
    for corner in 0..8 {
        let local = Vec3::new(
            (corner & 1) as f32,
            ((corner >> 1) & 1) as f32,
            ((corner >> 2) & 1) as f32,
        ) - Vec3::splat(0.5);
        let clip = transform * local.extend(1.0);
        if !clip.is_finite() || clip.w <= 1e-6 || clip.z < 0.0 {
            return Some(([0, 0], [cols - 1, rows - 1]));
        }
        let ndc = clip.truncate().truncate() / clip.w;
        let px = (ndc * Vec2::new(0.5, -0.5) + Vec2::splat(0.5)) * extent;
        lo = lo.min(px);
        hi = hi.max(px);
    }
    // Guard against CPU/GPU rounding at tile boundaries.
    lo -= Vec2::ONE;
    hi += Vec2::ONE;
    if hi.x < 0.0 || hi.y < 0.0 || lo.x >= extent.x || lo.y >= extent.y {
        return None;
    }
    let tile = |p: Vec2| {
        let p = (p / TILE_SIZE as f32).floor().max(Vec2::ZERO);
        [(p.x as u32).min(cols - 1), (p.y as u32).min(rows - 1)]
    };
    Some((tile(lo), tile(hi)))
}

/// Bit indices preserve the already sorted snapshot order across word boundaries.
/// Rebuilt from zero each frame, so deleted/moved decals leave no stale bits.
pub(crate) fn bin_decals(decals: &[DecalSnapshot], view_proj: Mat4, size: (u32, u32)) -> Vec<u32> {
    let (cols, rows) = tile_grid(size);
    let mut masks = vec![0; cols as usize * rows as usize * TILE_WORDS];
    for (index, decal) in decals.iter().take(MAX_DECALS).enumerate() {
        if decal.alpha <= 0.0 || decal.blend == 0 {
            continue;
        }
        let Some((lo, hi)) = projector_tiles(decal.model, view_proj, size) else {
            continue;
        };
        for y in lo[1]..=hi[1] {
            for x in lo[0]..=hi[0] {
                let offset = (y as usize * cols as usize + x as usize) * TILE_WORDS;
                masks[offset + index / 32] |= 1 << (index % 32);
            }
        }
    }
    masks
}

/// Preserve receiving geometry velocity unless a known projector moved.
pub(crate) fn previous_decal_model(
    d: &DecalSnapshot,
    previous: &std::collections::HashMap<u64, Mat4>,
    history_valid: bool,
) -> Mat4 {
    if history_valid && d.id != 0 {
        if let Some(model) = previous
            .get(&d.id)
            .filter(|m| m.is_finite() && **m != d.model)
        {
            return *model;
        }
    }
    Mat4::ZERO
}

/// A stable page table shared by shader dispatch and buffer upload.
type GraphKey = (u64, u64, u64);
fn page_key(g: &crate::snapshot::SgFrameGraph) -> GraphKey {
    (g.uid, g.identity_hash, g.params_key)
}
fn decal_key(d: &DecalSnapshot) -> GraphKey {
    (d.shader, d.sg_identity_hash, d.sg_params_key)
}

pub(crate) fn frame_graphs(
    snapshot: &crate::snapshot::RenderSnapshot,
) -> Vec<&crate::snapshot::SgFrameGraph> {
    let used: std::collections::BTreeSet<_> = snapshot
        .decals
        .iter()
        .take(MAX_DECALS)
        .filter(|d| d.shader != 0)
        .map(decal_key)
        .collect();
    let mut graphs: Vec<_> = snapshot
        .surface_graphs
        .iter()
        .filter(|g| {
            g.graph.kind == crate::shader_graph::SgKind::Decal
                && g.code.is_none()
                && used.contains(&page_key(g))
        })
        .collect();
    graphs.sort_by_key(|g| page_key(g));
    graphs.dedup_by_key(|g| page_key(g));
    graphs
}

/// Compiled variants are independent of dynamic values.
pub(crate) fn frame_variants<'a>(
    pages: &[&'a crate::snapshot::SgFrameGraph],
) -> Vec<&'a crate::snapshot::SgFrameGraph> {
    let mut variants = pages.to_vec();
    variants.dedup_by_key(|g| (g.uid, g.identity_hash));
    variants
}

/// Both indices are one-based; 0 selects the fixed-function path.
pub(crate) fn graph_indices(
    decal: &DecalSnapshot,
    pages: &[&crate::snapshot::SgFrameGraph],
    variants: &[&crate::snapshot::SgFrameGraph],
) -> (usize, usize) {
    let Ok(page) = pages.binary_search_by_key(&decal_key(decal), |g| page_key(g)) else {
        return (0, 0);
    };
    let variant = variants
        .binary_search_by_key(&(decal.shader, decal.sg_identity_hash), |g| {
            (g.uid, g.identity_hash)
        })
        .expect("variant for decal page");
    (variant + 1, page + 1)
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.decals.is_empty() {
        ctx.note_skip("нет декалей");
        return;
    }

    let stamp = ctx.gpu_stamp("decals");
    let rt = &ctx.resources.rt;
    // Snapshot the input attachments; a texture cannot be sampled while written.
    let copies: [(&wgpu::Texture, &wgpu::Texture); 5] = [
        (&rt.gbuffer0_tex, &rt.decal_copies[0].0),
        (&rt.gbuffer1_tex, &rt.decal_copies[1].0),
        (&rt.gbuffer2_tex, &rt.decal_copies[2].0),
        (&rt.mask_tex, &rt.decal_copies[3].0),
        (&rt.velocity_tex, &rt.decal_copies[4].0),
    ];
    for (src, dst) in copies {
        ctx.encoder.copy_texture_to_texture(
            src.as_image_copy(),
            dst.as_image_copy(),
            wgpu::Extent3d {
                width: rt.size.0.max(1),
                height: rt.size.1.max(1),
                depth_or_array_layers: 1,
            },
        );
    }

    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("decals"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                // Both transparent branches clear this attachment after opaque resolve.
                view: &rt.oit_accum,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer0,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer1,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer2,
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
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(
        ctx.resources
            .decal_graph_pipeline
            .as_ref()
            .unwrap_or(&ctx.resources.decal_pipeline),
    );
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.decal_group(), &[]);

    // One rectangle per tile; empty tiles collapse in the vertex shader.
    let (cols, rows) = tile_grid(rt.size);
    pass.draw(0..6, 0..cols * rows);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decal(model: Mat4) -> DecalSnapshot {
        DecalSnapshot {
            id: 0,
            shader: 0,
            sg_identity_hash: 0,
            sg_params_key: 0,
            model,
            inv_model: model.inverse(),
            color: Vec3::ONE,
            alpha: 0.5,
            roughness: 0.5,
            metal: 0.0,
            albedo_layer: 0,
            normal_layer: 0,
            mr_layer: 0,
            blend: crate::snapshot::decal_blend::ALBEDO,
        }
    }

    #[test]
    fn decal_motion_history_uses_id_not_order_and_rejects_stale_frames() {
        let mut d = decal(Mat4::IDENTITY);
        d.id = 42;
        let old = Mat4::from_translation(Vec3::X);
        let history = [(42, old), (43, Mat4::from_translation(Vec3::Y))]
            .into_iter()
            .collect();
        assert_eq!(previous_decal_model(&d, &history, true), old);
        assert_eq!(previous_decal_model(&d, &history, false), Mat4::ZERO);
        d.model = old;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
        d.id = 99;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
        d.id = 0;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
    }

    #[test]
    fn decal_override_pages_and_variants_are_independent() {
        use crate::shader_graph::{ShaderGraph, SG_PARAMS_PAGE_FLOATS};
        use crate::snapshot::SgFrameGraph;
        let entry = |identity_hash, params_key| SgFrameGraph {
            uid: 7,
            graph: ShaderGraph::new_decal("test"),
            params_key,
            params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: None,
            identity_hash,
            statics: Default::default(),
            code: None,
        };
        let a = entry(10, 100);
        let b = entry(10, 200);
        let c = entry(20, 100);
        let pages = vec![&a, &b, &c];
        let variants = frame_variants(&pages);
        assert_eq!(variants.len(), 2);
        let mut d = decal(Mat4::IDENTITY);
        d.shader = 7;
        d.sg_identity_hash = 10;
        d.sg_params_key = 100;
        assert_eq!(graph_indices(&d, &pages, &variants), (1, 1));
        d.sg_params_key = 200;
        assert_eq!(graph_indices(&d, &pages, &variants), (1, 2));
        d.sg_identity_hash = 20;
        d.sg_params_key = 100;
        assert_eq!(graph_indices(&d, &pages, &variants), (2, 3));
        d.sg_params_key = 999;
        assert_eq!(graph_indices(&d, &pages, &variants), (0, 0));
    }

    #[test]
    fn decal_tiles_keep_order_and_all_256_bits() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.1),
            glam::Quat::IDENTITY,
            Vec3::new(-0.5, 0.5, 0.5),
        );
        let masks = bin_decals(&vec![decal(model); MAX_DECALS], Mat4::IDENTITY, (64, 64));
        assert_eq!(&masks[..TILE_WORDS], &[u32::MAX; TILE_WORDS]);
        assert!(masks[TILE_WORDS..].iter().all(|&word| word == 0));
    }

    #[test]
    fn decal_tiles_handle_partial_tiles_near_plane_and_inactive_decals() {
        let mut inactive = decal(Mat4::IDENTITY);
        inactive.alpha = 0.0;
        let outside = decal(Mat4::from_translation(Vec3::new(3.0, 0.0, 1.0)));
        let masks = bin_decals(
            &[inactive, outside, decal(Mat4::IDENTITY)],
            Mat4::IDENTITY,
            (65, 33),
        );
        assert_eq!(tile_grid((65, 33)), (3, 2));
        for tile in masks.chunks_exact(TILE_WORDS) {
            assert_eq!(tile[0], 4);
            assert!(tile[1..].iter().all(|&word| word == 0));
        }
    }
}
