//! Conservative selection for an explicit Simulation LOD mesh-quality pin.
//! Only pre-authored geometry compatible with existing renderer bounds and
//! material section mapping may be admitted. No per-frame vertex scanning.
use crate::mesh::{CpuMesh, MeshAsset, MeshSurface};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimulationMeshQuality {
    Reduced,
    Abstract,
}

/// Effective baked level for an explicit pin in the ordinary raster/RT
/// geometry paths. GPU culling cannot address levels beyond its slot limit.
/// Skin and morph streams are indexed by base vertices.
pub(crate) fn explicit_mesh_lod(asset: &MeshAsset, pin: u8) -> u8 {
    if asset.skin.is_some() || asset.morphs.is_some() {
        return 0;
    }
    let count = asset
        .lod_count()
        .min(crate::resources::CULL_LOD_MAX as usize);
    usize::from(pin).min(count.saturating_sub(1)) as u8
}

fn valid_sections(cpu: &CpuMesh, surfaces: &[MeshSurface]) -> bool {
    if cpu.indices.is_empty()
        || cpu.indices.len() % 3 != 0
        || cpu
            .indices
            .iter()
            .any(|i| *i as usize >= cpu.vertices.len())
    {
        return false;
    }
    if surfaces.is_empty() {
        return true;
    }
    let mut end = 0usize;
    for s in surfaces {
        if s.first_index as usize != end || s.index_count == 0 || s.index_count % 3 != 0 {
            return false;
        }
        let Some(next) = end.checked_add(s.index_count as usize) else {
            return false;
        };
        if next > cpu.indices.len() {
            return false;
        }
        end = next;
    }
    end == cpu.indices.len()
}

fn sections_compatible(base: &[MeshSurface], lod: &[MeshSurface]) -> bool {
    match (base, lod) {
        ([], []) => true,
        ([], [one]) | ([one], []) => one.name.is_empty(),
        _ => base.len() == lod.len() && base.iter().zip(lod).all(|(a, b)| a.name == b.name),
    }
}

fn inside_base_bounds(asset: &MeshAsset, cpu: &CpuMesh) -> bool {
    if !asset.bounds_radius.is_finite()
        || asset.bounds_radius < 0.
        || !asset.bounds_center.iter().all(|v| v.is_finite())
        || !(0..3).all(|i| {
            asset.aabb_min[i].is_finite()
                && asset.aabb_max[i].is_finite()
                && asset.aabb_min[i] <= asset.aabb_max[i]
        })
    {
        return false;
    }
    // Base AABB and sphere are used by the existing culler/RT; reject a
    // candidate extending either bound instead of shrinking visibility.
    let radius2 = f64::from(asset.bounds_radius).powi(2);
    cpu.vertices.iter().all(|v| {
        (0..3).all(|i| v[i].is_finite() && v[i] >= asset.aabb_min[i] && v[i] <= asset.aabb_max[i])
            && (0..3)
                .map(|i| (f64::from(v[i]) - f64::from(asset.bounds_center[i])).powi(2))
                .sum::<f64>()
                <= radius2 * (1. + 1e-6) + 1e-12
    })
}

/// Select a real authored reduction without changing the original override.
/// Call on quality/asset-generation changes, not for each extracted instance.
/// No skinned/morphed mesh LODs are synthesized; absent compatible levels
/// are explicitly unsupported. Abstract chooses minimum index count among
/// compatible levels, deterministically preferring the lower level on ties.
pub fn select_simulation_mesh_lod(
    asset: &MeshAsset,
    authored: Option<u8>,
    quality: SimulationMeshQuality,
) -> Option<u8> {
    if asset.skin.is_some()
        || asset.morphs.is_some()
        || !valid_sections(&asset.cpu, &asset.surfaces)
    {
        return None;
    }
    let limit = asset
        .lod_count()
        .min(crate::resources::CULL_LOD_MAX as usize);
    let baseline = authored
        .map_or(0, usize::from)
        .min(asset.lod_count().saturating_sub(1));
    if baseline >= limit {
        return None;
    }
    let baseline_indices = asset.lod_cpu(baseline)?.indices.len();
    let mut compatible = (1.max(baseline)..limit).filter(|&i| {
        let lod = &asset.lods[i - 1];
        lod.cpu.indices.len() < asset.cpu.indices.len()
            && lod.cpu.indices.len() <= baseline_indices
            && valid_sections(&lod.cpu, &lod.surfaces)
            && sections_compatible(&asset.surfaces, &lod.surfaces)
            && inside_base_bounds(asset, &lod.cpu)
    });
    let selected = match quality {
        SimulationMeshQuality::Reduced => compatible.next(),
        SimulationMeshQuality::Abstract => {
            compatible.min_by_key(|&i| (asset.lods[i - 1].cpu.indices.len(), i))
        }
    }?;
    u8::try_from(selected).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{compute_bounds, MeshLod};
    fn cpu(indices: usize) -> CpuMesh {
        let mut vertices = vec![[0.; 16]; 3];
        vertices[1][0] = 1.;
        vertices[2][1] = 1.;
        CpuMesh {
            vertices,
            indices: (0..indices).map(|i| (i % 3) as u32).collect(),
        }
    }
    fn asset() -> MeshAsset {
        let base = cpu(12);
        let (bounds_center, bounds_radius, aabb_min, aabb_max) = compute_bounds(&base);
        MeshAsset {
            name: "simulation quality probe".into(),
            cpu: base,
            bounds_center,
            bounds_radius,
            aabb_min,
            aabb_max,
            obb_k: vec![],
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: vec![],
            lods: vec![
                MeshLod {
                    name: "lod1".into(),
                    cpu: cpu(6),
                    surfaces: vec![],
                },
                MeshLod {
                    name: "lod2".into(),
                    cpu: cpu(3),
                    surfaces: vec![],
                },
            ],
            cols: vec![],
            generation: 0,
        }
    }
    #[test]
    fn selects_real_reduction_and_respects_authored_coarse_pin() {
        let a = asset();
        assert_eq!(
            select_simulation_mesh_lod(&a, None, SimulationMeshQuality::Reduced),
            Some(1)
        );
        assert_eq!(
            select_simulation_mesh_lod(&a, Some(0), SimulationMeshQuality::Abstract),
            Some(2)
        );
        assert_eq!(
            select_simulation_mesh_lod(&a, Some(2), SimulationMeshQuality::Reduced),
            Some(2)
        );
    }
    #[test]
    fn rejects_incompatible_sections_bounds_and_indices() {
        let mut a = asset();
        a.lods[0].cpu.vertices[0][0] = 2.;
        a.lods[1].cpu.indices[0] = 100;
        assert_eq!(
            select_simulation_mesh_lod(&a, None, SimulationMeshQuality::Abstract),
            None
        );
        a.lods[1].cpu = cpu(3);
        a.lods[1].surfaces = vec![MeshSurface {
            name: "wrong material".into(),
            first_index: 0,
            index_count: 3,
        }];
        assert_eq!(
            select_simulation_mesh_lod(&a, None, SimulationMeshQuality::Reduced),
            None
        );
    }
}
