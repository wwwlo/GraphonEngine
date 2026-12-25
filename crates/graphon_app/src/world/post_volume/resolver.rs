//! Blend the authored parameters and the visible (premultiplied) effect gains
//! separately. Turning on a 0.8 bloom in a quarter-weight zone produces 0.2,
//! independent of the unused intensity stored by the disabled global effect.
use super::{catalog::POST_FIELDS, PostVolumeNode};
use crate::{scene::LocalEffect, world::World};
use graphon_render::{
    shader_graph::SgParamValue as Value, snapshot::PostSettingsSnapshot as Post, SharpenDeblurMode,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct PostLayerIntensities {
    pub lut_target: f32,
    pub lut_after: f32,
    pub dirt_target: f32,
    pub dirt_after: f32,
}

fn mix(x: f32, y: f32, w: f32) -> f32 {
    if w >= 1.0 {
        y
    } else if w <= 0.0 || x == y {
        x
    } else {
        let d = y - x;
        if d.is_finite() {
            x + d * w
        } else {
            (1.0 - w) * x + w * y
        }
    }
}
pub(super) fn blend_value(old: &Value, target: &Value, w: f32) -> Value {
    match (old, target) {
        (Value::Scalar(a), Value::Scalar(b)) if b.is_finite() => Value::Scalar(mix(*a, *b, w)),
        (Value::Vec2(a), Value::Vec2(b)) if b.iter().all(|n| n.is_finite()) => {
            Value::Vec2(std::array::from_fn(|i| mix(a[i], b[i], w)))
        }
        (Value::Vec3(a), Value::Vec3(b)) if b.iter().all(|n| n.is_finite()) => {
            Value::Vec3(std::array::from_fn(|i| mix(a[i], b[i], w)))
        }
        (Value::Int(_), Value::Int(_)) | (Value::Bool(_), Value::Bool(_)) if w >= 0.5 => {
            target.clone()
        }
        _ => old.clone(),
    }
}

fn base_gate(world: &World, e: LocalEffect) -> f32 {
    use LocalEffect::*;
    let p = &world.post;
    f32::from(match e {
        Bloom => world.bloom_enabled,
        DepthOfField => world.dof_enabled,
        BokehDof => world.dof_enabled && p.bokeh_dof.enabled,
        Flares => world.flares_enabled,
        AutoExposure => world.auto_exposure_enabled,
        Dlaa => world.dlaa_enabled,
        Smaa => world.smaa_enabled,
        MotionBlur => p.motion_blur.enabled,
        Kuwahara => p.kuwahara.enabled,
        LensDirt => p.lens_dirt.enabled,
        LensDistortion => p.lens_distortion.enabled,
        AnamorphicStreaks => p.anamorphic_streaks.enabled,
        Lut3d => p.lut3d.enabled,
        SharpenDeblur => p.sharpen_deblur.mode != SharpenDeblurMode::Off,
        _ => true,
    })
}

pub(crate) fn enabled_on_base(world: &World, e: LocalEffect) -> bool {
    base_gate(world, e) > 0.
}

// These parameters are both a gate and an amount, with zero defaults. Turning
// the effect on explicitly uses a useful starting value unless the author
// explicitly overrides its amount (including zero).
fn activation_default(key: &str) -> Option<f32> {
    Some(match key {
        "auto_exposure" => 1.,
        "local_exposure.strength" => 0.5,
        "dof_max_coc" => 4.,
        "flare_intensity" | "anamorphic_intensity" => 0.25,
        "ca_strength" => 1.,
        "grain_intensity" => 0.05,
        "pixelate" => 4.,
        "purkinje" | "daltonize" | "night_vision" | "thermal" => 1.,
        "bands" => 0.1,
        "frame_width" => 0.04,
        _ => return None,
    })
}

impl World {
    fn gate_legacy_post(&self, mut p: Post) -> Post {
        if !self.bloom_enabled {
            p.bloom_intensity = 0.;
        }
        if !self.dof_enabled {
            p.bokeh_dof.enabled = false;
            p.dof_max_coc = 0.;
        }
        if !self.flares_enabled {
            p.flare_intensity = 0.;
            p.anamorphic_intensity = 0.;
        }
        if !self.auto_exposure_enabled {
            p.auto_exposure = 0.;
        }
        if !self.dlaa_enabled {
            p.dlaa_strength = 0.;
        } else if self.dlaa_debug {
            p.dlaa_strength = -1.;
        }
        if !self.smaa_enabled {
            p.smaa_threshold = 0.;
        } else if self.smaa_debug {
            p.smaa_threshold = -graphon_render::snapshot::DEFAULT_SMAA_THRESHOLD;
        }
        p
    }
    /// Resolve directly into the normal frame settings: one draw of each effect,
    /// regardless of the number of overlapping volumes.
    #[cfg(test)]
    pub(crate) fn resolve_local_post(&self, hits: &[(&PostVolumeNode, f32)]) -> Post {
        self.resolve_local_post_observed(hits, |_, _, _| {})
    }
    pub(crate) fn resolve_local_post_observed(
        &self,
        hits: &[(&PostVolumeNode, f32)],
        mut observe: impl FnMut(&PostVolumeNode, f32, PostLayerIntensities),
    ) -> Post {
        // Original fast path: no per-effect scans or extra GPU work outside zones.
        // Old scalar-only volumes preserve their original order, gates and authored values.
        if hits.iter().all(|(v, _)| v.profile.is_empty()) {
            let mut post = self.post;
            for &(v, w) in hits {
                v.blend_into(&mut post, w);
            }
            return self.gate_legacy_post(post);
        }
        let mut raw = self.post;
        let mut out = raw;
        let mut gates = [1.; LocalEffect::ALL.len()];
        for &e in LocalEffect::ALL {
            gates[e as usize] = base_gate(self, e);
        }
        for f in POST_FIELDS {
            if let Some(n) = f.neutral {
                if gates[f.effect as usize] == 0. {
                    (f.write)(&mut out, &Value::Scalar(n));
                }
            }
        }
        let mut sharpen_mode = raw.sharpen_deblur.mode;
        for &(volume, w) in hits {
            let mut stats = PostLayerIntensities::default();
            for f in POST_FIELDS {
                let e = f.effect as usize;
                let switch = volume.profile.effects.get(&f.effect).copied();
                let explicit = volume.overrides.get(f.key);
                let is_lut = f.key == "lut3d.intensity";
                let is_dirt = f.key == "lens_dirt.intensity";
                if switch.is_none() && explicit.is_none() && !is_lut && !is_dirt {
                    continue;
                }
                let old = (f.read)(&raw);
                let mut target = explicit
                    .map(|v| blend_value(&old, v, 1.))
                    .unwrap_or_else(|| old.clone());
                if switch == Some(true)
                    && explicit.is_none()
                    && matches!(target,Value::Scalar(v) if v==0.)
                {
                    if let Some(default) = activation_default(f.key) {
                        target = Value::Scalar(default);
                    }
                }
                let mixed = blend_value(&old, &target, w);
                (f.write)(&mut raw, &mixed);
                if let (Some(n), Value::Scalar(b), Value::Scalar(current)) =
                    (f.neutral, &target, (f.read)(&out))
                {
                    // With no new switch, inheriting a partially mixed profile must
                    // preserve its current visible contribution (not re-apply the fractional gate).
                    let goal = match switch {
                        Some(true) => *b,
                        Some(false) => n,
                        None if matches!(explicit, Some(Value::Scalar(v)) if v.is_finite()) => {
                            mix(n, *b, gates[e])
                        }
                        None => current,
                    };
                    let after = mix(current, goal, w);
                    (f.write)(&mut out, &Value::Scalar(after));
                    if is_lut {
                        stats.lut_target = goal;
                        stats.lut_after = after;
                    }
                    if is_dirt {
                        stats.dirt_target = goal;
                        stats.dirt_after = after;
                    }
                } else {
                    (f.write)(&mut out, &mixed);
                }
            }
            if let Some(Value::Int(i)) = volume.overrides.get("sharpen_deblur.mode") {
                if w >= 0.5 && (0..=3).contains(&i.0) {
                    sharpen_mode = super::catalog::mode_value(i.0);
                }
            }
            // Legacy CAS and the explicit sharpen/deblur are alternatives, not additive.
            if let Some(&on) = volume.profile.effects.get(&LocalEffect::SharpenDeblur) {
                if on
                    && matches!(
                        sharpen_mode,
                        SharpenDeblurMode::Off | SharpenDeblurMode::Legacy
                    )
                {
                    if w >= 0.5 || sharpen_mode == SharpenDeblurMode::Off {
                        sharpen_mode = SharpenDeblurMode::Sharpen;
                    }
                } else if !on
                    && (w >= 1. || (sharpen_mode == SharpenDeblurMode::Legacy && w >= 0.5))
                {
                    sharpen_mode = SharpenDeblurMode::Off;
                }
            }
            for (&e, &on) in &volume.profile.effects {
                let gate = &mut gates[e as usize];
                *gate = mix(*gate, f32::from(on), w);
            }
            observe(volume, w, stats);
        }
        let enabled = |e: LocalEffect| gates[e as usize] > 0.;
        out.motion_blur.enabled = enabled(LocalEffect::MotionBlur);
        out.bokeh_dof.enabled = enabled(LocalEffect::BokehDof);
        out.lens_dirt.enabled = enabled(LocalEffect::LensDirt);
        out.lens_distortion.enabled = enabled(LocalEffect::LensDistortion);
        out.anamorphic_streaks.enabled = enabled(LocalEffect::AnamorphicStreaks);
        out.kuwahara.enabled = enabled(LocalEffect::Kuwahara);
        out.lut3d.enabled = enabled(LocalEffect::Lut3d);
        out.sharpen_deblur.mode = sharpen_mode;
        if !enabled(LocalEffect::Smaa) {
            out.smaa_threshold = 0.;
        }
        // Visualization flags remain renderer diagnostics, not artistic overrides.
        if self.smaa_enabled && self.smaa_debug && enabled(LocalEffect::Smaa) {
            out.smaa_threshold = -graphon_render::snapshot::DEFAULT_SMAA_THRESHOLD;
        }
        if self.dlaa_enabled && self.dlaa_debug && enabled(LocalEffect::Dlaa) {
            out.dlaa_strength = -1.;
        }
        out
    }
}
