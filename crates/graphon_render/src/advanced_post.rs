//! Optional camera effects. Allocate only active effects, before immutable parallel encoding.
//! Source attachments are bound once per target generation; no allocation in an encode pass.
use crate::{
    anamorphic_streaks::AnamorphicStreaksGpu,
    bokeh_dof::BokehDofGpu,
    kuwahara::KuwaharaGpu,
    lens_dirt::LensDirtGpu,
    lens_distortion::LensDistortionGpu,
    local_exposure::LocalExposureGpu,
    lut3d::Lut3dGpu,
    motion_blur::MotionBlurGpu,
    post_chain::HdrColor,
    resources::FrameResources,
    stage::{FrameContext, Stage},
    DebugView, RenderSnapshot,
};
use wgpu::{Device, Queue};

#[derive(Default)]
pub(crate) struct AdvancedPost {
    pub(crate) motion: Option<MotionBlurGpu>,
    pub(crate) bokeh: Option<BokehDofGpu>,
    pub(crate) local: Option<LocalExposureGpu>,
    pub(crate) lut: Option<Lut3dGpu>,
    pub(crate) dirt: Option<LensDirtGpu>,
    pub(crate) streaks: Option<AnamorphicStreaksGpu>,
    pub(crate) distortion: Option<LensDistortionGpu>,
    pub(crate) kuwahara: Option<KuwaharaGpu>,
    generation: u64,
    pub(crate) motion_valid: bool,
}

impl AdvancedPost {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        res: &mut FrameResources,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        post: &crate::snapshot::PostSettingsSnapshot,
        stages: &[Stage],
        skips: &[Option<&str>],
        jitter: [f32; 2],
        previous_jitter: [f32; 2],
        previous_vp: Option<glam::Mat4>,
        reset: bool,
    ) {
        let wanted = post.motion_blur.active()
            || post.bokeh_dof.active()
            || post.local_exposure.enabled()
            || post.lut3d.is_active()
            || post.lens_dirt.active() && post.bloom_intensity > 0.
            || post.anamorphic_streaks.active()
            || post.lens_distortion.active()
            || post.kuwahara.active();
        let state = &mut res.advanced_post;
        if snapshot.debug_view != DebugView::Final || !wanted {
            *state = Self::default();
            return;
        }
        let generation = res.rt_shared_generation;
        if generation != state.generation {
            *state = Self {
                generation,
                ..Default::default()
            };
        }
        // Custom/diagnostic schedules may omit or reorder producers. Never bind stale targets.
        let index = |name| {
            stages
                .iter()
                .zip(skips)
                .position(|(s, skip)| s.name == name && skip.is_none())
        };
        let Some((taa, composite)) = index("taa")
            .zip(index("post_composite"))
            .filter(|(a, b)| a < b)
        else {
            *state = Self::default();
            return;
        };
        let within_hdr = |name| index(name).filter(|i| taa < *i && *i < composite);
        let hdr_slots = crate::post_chain::PostStageSlots::CANONICAL.map(within_hdr);
        let rt = &res.rt;
        let hdr = crate::passes::gbuffer::light_buffer_format();
        // The schedule-gated settings are also the source of the composite uniforms.
        if post.lens_dirt.active() && post.bloom_intensity > 0. {
            LensDirtGpu::prepare(
                &mut state.dirt,
                device,
                queue,
                &res.bloom_up_pipeline,
                post.lens_dirt,
                snapshot.lens_dirt_mask.as_deref(),
                snapshot.local_post.dirt.as_deref(),
            );
        } else {
            state.dirt = None;
        }
        if post.anamorphic_streaks.active() {
            state
                .streaks
                .get_or_insert_with(|| AnamorphicStreaksGpu::new(device, rt))
                .prepare(queue, post.anamorphic_streaks);
        } else {
            state.streaks = None;
        }
        if post.kuwahara.active() {
            if state.kuwahara.is_none() {
                state.kuwahara = KuwaharaGpu::try_new(device, rt, res.target_format);
            }
            if let Some(gpu) = &mut state.kuwahara {
                gpu.prepare(queue, post.kuwahara);
            }
        } else {
            state.kuwahara = None;
        }
        if post.lens_distortion.active() {
            state
                .distortion
                .get_or_insert_with(|| LensDistortionGpu::new(device, rt, res.target_format))
                .prepare(queue, post.lens_distortion);
        } else {
            state.distortion = None;
        }
        let motion_slot =
            within_hdr("motion_blur").filter(|i| hdr_slots.iter().flatten().all(|s| i < s));
        // Transparent moments are cleared/published by forward_transparent; the assembled
        // motion field also needs G-buffer and composite depth from the same frame.
        let motion_sources = [
            "gbuffer",
            "composite_depth",
            "forward_transparent",
            "forward_transparency_resolve",
        ]
        .into_iter()
        .all(|name| index(name).zip(motion_slot).is_some_and(|(a, b)| a < b));
        if post.motion_blur.active() && motion_sources {
            let gpu = state
                .motion
                .get_or_insert_with(|| MotionBlurGpu::new(device, rt, hdr));
            state.motion_valid = !reset && previous_vp.is_some();
            gpu.prepare(
                queue,
                snapshot,
                jitter,
                previous_vp.map(|_| previous_jitter),
                previous_vp,
                reset,
            );
        } else {
            state.motion = None;
            state.motion_valid = false;
        }
        if post.bokeh_dof.active()
            && within_hdr("dof").is_some_and(|i| {
                ["gbuffer", "composite_depth"]
                    .into_iter()
                    .all(|name| index(name).is_some_and(|d| d < i))
            })
        {
            state
                .bokeh
                .get_or_insert_with(|| BokehDofGpu::new(device, rt, hdr))
                .prepare(queue, snapshot);
        } else {
            state.bokeh = None;
        }
        if post.local_exposure.enabled()
            && within_hdr("local_exposure")
                .is_some_and(|i| hdr_slots.iter().flatten().all(|s| *s < i))
        {
            state
                .local
                .get_or_insert_with(|| LocalExposureGpu::new(device, rt, hdr))
                .prepare(queue, snapshot);
        } else {
            state.local = None;
        }
        let luts = match &snapshot.local_post.lut {
            Some(mix) => crate::optical_mix::Samples::from_pairs(
                mix.iter()
                    .filter(|(lut, _)| !lut.is_display_identity())
                    .map(|(lut, w)| (lut.as_ref(), *w)),
            ),
            None => crate::optical_mix::Samples::from_pairs(
                snapshot
                    .lut3d_asset
                    .iter()
                    .filter(|lut| !lut.is_display_identity())
                    .map(|lut| (lut.as_ref(), 1.0)),
            ),
        };
        if post.lut3d.is_active() && luts.first().is_some() {
            let gpu = state.lut.get_or_insert_with(|| {
                Lut3dGpu::for_mix(
                    device,
                    queue,
                    [&rt.intermediate, &rt.sharpened],
                    crate::resources::ldr_format_of(res.target_format),
                    &luts,
                )
            });
            gpu.update_mix(device, queue, &luts, post.lut3d.intensity);
        } else {
            state.lut = None;
        }
    }
}

pub(crate) fn run_motion_blur(ctx: &mut FrameContext) {
    let state = &ctx.resources.advanced_post;
    let Some(gpu) = state.motion.as_ref().filter(|_| state.motion_valid) else {
        ctx.note_skip("Motion Blur disabled or no valid previous frame");
        return;
    };
    let src = HdrColor::Resolved;
    gpu.encode(
        ctx,
        src.binding(ctx.frame_index),
        src.next_target(&ctx.resources.rt),
    );
}

pub(crate) fn run_local_exposure(ctx: &mut FrameContext) {
    let Some(gpu) = &ctx.resources.advanced_post.local else {
        ctx.note_skip("Local Exposure disabled");
        return;
    };
    let src = ctx.post_plan.local_input;
    gpu.encode(
        ctx,
        src.binding(ctx.frame_index),
        src.next_target(&ctx.resources.rt),
    );
}

/// Suppress a single motion-blur exposure across a cut of the *same* camera.
/// Camera axes are taken from inverse view (world space); the trace of the
/// relative rotation also detects optical-axis roll. Does not invalidate TAA.
pub(crate) fn camera_cut(
    previous: Option<(glam::Vec3, glam::Mat3)>,
    position: glam::Vec3,
    basis: glam::Mat3,
) -> bool {
    let Some((old_pos, old_basis)) = previous else {
        return true;
    };
    let delta2 = position.distance_squared(old_pos);
    if !delta2.is_finite() || delta2 > 25.0 {
        return true;
    }
    let trace = old_basis
        .to_cols_array_2d()
        .into_iter()
        .zip(basis.to_cols_array_2d())
        .try_fold(0.0, |sum, (a, b)| {
            let a = glam::Vec3::from_array(a).try_normalize()?;
            let b = glam::Vec3::from_array(b).try_normalize()?;
            Some(sum + a.dot(b))
        });
    // For a rigid rotation, trace = 1 + 2*cos(angle); 60 degrees is 2.
    trace.is_none_or(|value| !value.is_finite() || value < 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat3, Vec3};
    #[test]
    fn motion_cut_handles_rotation_roll_translation_and_invalid_pose() {
        let start = Vec3::new(1.0, 3.0, -4.0);
        let basis = Mat3::from_rotation_y(0.73) * Mat3::from_rotation_x(-0.2);
        let prev = Some((start, basis));
        assert!(camera_cut(None, start, basis));
        assert!(!camera_cut(
            prev,
            start + Vec3::X * 4.9,
            basis * Mat3::from_rotation_x(0.07)
        ));
        assert!(camera_cut(prev, start + Vec3::Y * 5.1, basis));
        assert!(camera_cut(prev, start, Mat3::from_rotation_y(1.2) * basis));
        assert!(camera_cut(prev, start, basis * Mat3::from_rotation_z(1.2)));
        assert!(camera_cut(prev, start, Mat3::ZERO));
        assert!(camera_cut(prev, Vec3::splat(f32::NAN), basis));
    }
}
