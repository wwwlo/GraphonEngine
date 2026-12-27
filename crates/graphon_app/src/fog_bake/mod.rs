//! Offline, scene-space fog density bake. No renderer or UI-thread work is done here.
use crate::scene::{FogBakeFormat, FogBakeRule, FogRuleMode, FogRuleOp};
use glam::{Mat4, Vec3};
use std::sync::atomic::{AtomicBool, Ordering};
mod capture;
mod geometry;
mod signature;
mod solid;
pub use capture::{capture, marker, snapshot, source_info, BakeSnapshot, SourceInfo};
pub use signature::fingerprint;
#[cfg(test)]
mod tests;
pub const DEFAULT_BUDGET: usize = 256 << 20;
pub const ALGORITHM_VERSION: u32 = 1;
const CHUNK: usize = 2048;
pub type Triangle = [[f32; 3]; 3];
#[derive(Clone, Debug)]
pub struct BakeSource {
    pub id: u64,
    pub tags: Vec<String>,
    pub triangles: Vec<Triangle>,
}
#[derive(Clone, Debug)]
pub struct BakeInput {
    pub local_to_world: Mat4,
    pub resolution: [u32; 3],
    pub format: FogBakeFormat,
    pub rules: Vec<FogBakeRule>,
    pub sources: Vec<BakeSource>,
}
#[derive(Debug)]
pub struct BakeOutput {
    pub density: Vec<f32>,
    pub fingerprint: u64,
    pub warnings: Vec<String>,
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Fog bake cancelled".into())
    } else {
        Ok(())
    }
}
fn matches(rule: &FogBakeRule, tags: &[String]) -> bool {
    rule.tags.iter().filter(|q| !q.is_empty()).any(|q| {
        tags.iter()
            .any(|tag| crate::project::tag_matches(q, tag, rule.include_children))
    })
}
fn size(
    mat: Mat4,
    dims: [u32; 3],
    format: FogBakeFormat,
    rules: &[FogBakeRule],
    triangles: usize,
    budget: usize,
) -> Result<usize, String> {
    if !mat.is_finite()
        || !mat.inverse().is_finite()
        || mat.x_axis.w != 0.
        || mat.y_axis.w != 0.
        || mat.z_axis.w != 0.
        || mat.w_axis.w != 1.
    {
        return Err("Invalid fog volume transform".into());
    }
    if dims.iter().any(|&v| v == 0 || v > 512) {
        return Err("Fog resolution must be 1..512 on each axis".into());
    }
    for r in rules {
        if !r.offset.is_finite()
            || r.offset < 0.
            || !r.distance.is_finite()
            || r.distance <= 0.
            || !(r.offset + r.distance).is_finite()
            || !r.density.is_finite()
            || r.density < 0.
            || !r.falloff.is_finite()
            || r.falloff <= 0.
        {
            return Err("Invalid fog rule: distance/falloff must be positive, offset/density nonnegative and finite".into());
        }
    }
    let n = dims
        .into_iter()
        .try_fold(1usize, |a, b| a.checked_mul(b as usize))
        .ok_or("Fog resolution overflow")?;
    let payload = n
        .checked_mul(if format == FogBakeFormat::R8Unorm {
            1
        } else {
            2
        })
        .ok_or("Fog payload overflow")?;
    let limit = graphon_render::resources::fog_media::MAX_FIELD_BYTES;
    if payload > limit {
        return Err(format!(
            "Fog payload {payload} bytes exceeds GPU per-field cap {limit} bytes"
        ));
    }
    // Includes captured geometry, conservative BVH build/weld scratch, f32 field and encoded output.
    let bytes = n
        .checked_mul(
            4 + if format == FogBakeFormat::R8Unorm {
                1
            } else {
                2
            },
        )
        .and_then(|b| triangles.checked_mul(768).and_then(|t| t.checked_add(b)))
        .ok_or("Fog bake workspace overflow")?;
    if bytes > budget {
        return Err(format!(
            "Fog bake requires up to {bytes} bytes, budget {budget}"
        ));
    }
    Ok(n)
}
fn combine(old: f32, value: f32, op: FogRuleOp) -> f32 {
    match op {
        FogRuleOp::Add => old + value,
        FogRuleOp::Max => old.max(value),
        FogRuleOp::Subtract => (old - value).max(0.),
        FogRuleOp::Replace => value,
        FogRuleOp::Exclude => 0.,
    }
}
fn influence(r: &FogBakeRule, d: f32) -> Option<f32> {
    if d < r.offset || d > r.offset + r.distance {
        return None;
    }
    let t = (1. - (d - r.offset) / r.distance).clamp(0., 1.);
    Some(
        r.density
            * if r.falloff == 1. {
                t
            } else {
                t.powf(r.falloff)
            },
    )
}
pub fn bake(
    input: &BakeInput,
    budget_bytes: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<BakeOutput, String> {
    check_cancel(cancel)?;
    let nt = input
        .sources
        .iter()
        .try_fold(0usize, |a, s| a.checked_add(s.triangles.len()))
        .ok_or("Fog triangle count overflow")?;
    let n = size(
        input.local_to_world,
        input.resolution,
        input.format,
        &input.rules,
        nt,
        budget_bytes,
    )?;
    progress(0, n);
    let mut objects = Vec::new();
    let mut warnings = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for s in &input.sources {
        check_cancel(cancel)?;
        if !ids.insert(s.id) {
            return Err(format!("Duplicate fog source ID {}", s.id));
        }
        let mut matched = input
            .rules
            .iter()
            .filter(|r| matches(r, &s.tags))
            .peekable();
        if matched.peek().is_none() {
            continue;
        }
        if s.triangles.is_empty() {
            warnings.push(format!("Source {}: empty mesh", s.id));
            continue;
        }
        let inside = matched.any(|r| r.mode == FogRuleMode::InsideMesh);
        let obj = geometry::Object::new(s, inside, cancel)?;
        if inside && !obj.closed {
            warnings.push(format!(
                "Source {}: Inside Mesh skipped (open, non-manifold or inconsistent solid)",
                s.id
            ));
        }
        objects.push(obj);
    }
    let mut jobs = Vec::new();
    for (i, r) in input.rules.iter().enumerate() {
        let candidates: Vec<_> = objects
            .iter()
            .filter(|o| {
                matches(r, &o.source.tags) && (r.mode != FogRuleMode::InsideMesh || o.closed)
            })
            .collect();
        if candidates.is_empty() {
            warnings.push(format!("Rule {}: no usable matching objects", i + 1));
        } else {
            jobs.push((r, candidates));
        }
    }
    if jobs.is_empty() {
        return Err(format!(
            "No usable static fog sources. {}",
            warnings.join("; ")
        ));
    }
    jobs.sort_by_key(|(r, _)| r.priority);
    let mut density = Vec::new();
    density
        .try_reserve_exact(n)
        .map_err(|_| "Insufficient memory for fog voxels")?;
    let [nx, ny, nz] = input.resolution.map(|d| d as usize);
    let inv = Vec3::new(2. / nx as f32, 2. / ny as f32, 2. / nz as f32);
    for start in (0..n).step_by(CHUNK) {
        check_cancel(cancel)?;
        let end = (start + CHUNK).min(n);
        for k in start..end {
            let voxel = Vec3::new(
                (k % nx) as f32,
                ((k / nx) % ny) as f32,
                (k / (nx * ny)) as f32,
            );
            let p = input
                .local_to_world
                .transform_point3((voxel + Vec3::splat(0.5)) * inv - Vec3::ONE);
            if !p.is_finite() {
                return Err("Nonfinite world-space voxel center".into());
            }
            let mut value = 0.;
            for (r, objects) in &jobs {
                let mut best: Option<f32> = None;
                for o in objects {
                    let v = if r.mode == FogRuleMode::InsideMesh {
                        o.contains(p).then_some(r.density)
                    } else {
                        o.distance(p, r.mode, r.offset + r.distance)
                            .and_then(|d| influence(r, d))
                    };
                    if let Some(v) = v {
                        best = Some(best.map_or(v, |b| b.max(v)));
                        if v == r.density || r.operation == FogRuleOp::Exclude {
                            break;
                        }
                    }
                }
                if let Some(v) = best {
                    value = combine(value, v, r.operation);
                }
            }
            if !value.is_finite() {
                return Err("Fog rule sum overflow".into());
            }
            density.push(value);
        }
        progress(end, n);
    }
    check_cancel(cancel)?;
    let fingerprint = signature::fingerprint_checked(input, cancel)?;
    Ok(BakeOutput {
        density,
        fingerprint,
        warnings,
    })
}
