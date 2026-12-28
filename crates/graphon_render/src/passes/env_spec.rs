//! Current-frame sky GGX prefilter and split-sum BRDF LUT.
//! Source identity includes the selected Sky variant and its actual inputs.
//! The recording workers publish cache keys through ordered side effects.
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::stage::FrameContext;

/// Хэшируемые параметры неба. Отдельная структура — чтобы юнит-тесты не
/// собирали весь RenderSnapshot.
#[derive(Clone, Debug)]
struct SkyInput {
    sun_dir: [f32; 3],
    sun_color: [f32; 3],
    sun_intensity: f32,
    sun_size: f32,
    ambient_sky: [f32; 3],
    ambient_ground: [f32; 3],
    sky_env_key: u64,
    sky_graph_uid: u64,
    sky_env_intensity: f32,
}

fn sky_input(s: &crate::snapshot::RenderSnapshot) -> SkyInput {
    let sun = s.sun.unwrap_or(crate::snapshot::DirectionalSnapshot {
        dir_to_light: glam::vec3(0.0, 1.0, 0.0),
        color: glam::Vec3::ONE,
        intensity: 0.0,
        sun_size: 0.0,
    });
    SkyInput {
        sun_dir: sun.dir_to_light.to_array(),
        sun_color: sun.color.to_array(),
        sun_intensity: sun.intensity,
        sun_size: sun.sun_size,
        ambient_sky: s.ambient_sky.to_array(),
        ambient_ground: s.ambient_ground.to_array(),
        sky_env_key: s.sky_source.hdri().map_or(0, |e| e.key),
        sky_graph_uid: s.sky_source.graph().map_or(0, |g| g.uid),
        sky_env_intensity: s.sky_env_intensity,
    }
}

/// FNV-1a по побайтовому представлению полей: любое изменение параметров
/// неба (включая смену HDRI/графа) даёт новый хэш → перебейк.
fn sky_hash(i: &SkyInput) -> u64 {
    let mut bytes = Vec::with_capacity(96);
    for v in i
        .sun_dir
        .iter()
        .chain(i.sun_color.iter())
        .chain(i.ambient_sky.iter())
        .chain(i.ambient_ground.iter())
        .chain([i.sun_intensity, i.sun_size, i.sky_env_intensity].iter())
    {
        bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    bytes.extend_from_slice(&i.sky_env_key.to_le_bytes());
    bytes.extend_from_slice(&i.sky_graph_uid.to_le_bytes());
    crate::hash::fnv1a(&bytes)
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SkyPlan {
    pub key: u64,
    pub env_key: u64,
    pub panorama_key: u64,
    pub probe_key: u64,
    pub source: u64,
    pub variant: Option<usize>,
    pub scene_history: bool,
}

impl SkyPlan {
    /// Ambient probes stop integrating once converged. Keep their generation
    /// through small orbital steps, but refresh it as the lighting changes.
    pub(crate) fn ambient_key(&self, s: &crate::snapshot::RenderSnapshot) -> u64 {
        if !s.celestial.automatic {
            return self.key;
        }
        let mut h = DefaultHasher::new();
        self.source.hash(&mut h);
        let bucket = |v: glam::Vec3| (v * 16.).round().as_ivec3().to_array();
        if let Some(sun) = s.sun {
            bucket(sun.dir_to_light).hash(&mut h);
            bucket(sun.color * sun.intensity).hash(&mut h);
        }
        bucket(s.ambient_sky).hash(&mut h);
        bucket(s.ambient_ground).hash(&mut h);
        h.finish()
    }

    pub(crate) fn for_frame(
        s: &crate::snapshot::RenderSnapshot,
        r: &crate::resources::FrameResources,
        frame: u64,
    ) -> Self {
        let mut h = DefaultHasher::new();
        s.scene_serial.hash(&mut h);
        std::mem::discriminant(&s.sky_source).hash(&mut h);
        let exact_sky = sky_input(s);
        let mut motion = DefaultHasher::new();
        let mut coarse = DefaultHasher::new();
        if s.celestial.automatic {
            // Animated sun directions are not structural edits. Do not remove
            // every other rolling probe or reset transport at every clock tick.
            let mut stable = exact_sky.clone();
            stable.sun_dir = [0.; 3];
            stable.sun_color = [0.; 3];
            stable.sun_intensity = 0.;
            stable.sun_size = 0.;
            stable.ambient_sky = [0.; 3];
            stable.ambient_ground = [0.; 3];
            sky_hash(&stable).hash(&mut h);
            sky_hash(&exact_sky).hash(&mut motion);
            let mut reduced = exact_sky;
            for x in reduced
                .sun_dir
                .iter_mut()
                .chain(&mut reduced.sun_color)
                .chain(&mut reduced.ambient_sky)
                .chain(&mut reduced.ambient_ground)
                .chain(std::iter::once(&mut reduced.sun_intensity))
            {
                *x = (*x * 256.).round() / 256.;
            }
            reduced.sun_size = (reduced.sun_size * 10_000.).round() / 10_000.;
            sky_hash(&reduced).hash(&mut coarse);
            s.celestial.discontinuity.hash(&mut h);
            (
                s.celestial.moon_radius_rad > 0.,
                s.celestial.star_radiance > 0.,
            )
                .hash(&mut h);
        } else {
            sky_hash(&exact_sky).hash(&mut h);
        }
        if s.celestial.enabled() {
            s.celestial.appearance_hash(false, &mut motion);
            s.celestial.appearance_hash(true, &mut coarse);
        }
        // Option discriminants distinguish a raw HDRI (even key zero) from
        // procedural sky, and a requested-but-unavailable graph from both.
        s.sky_source
            .hdri()
            .map(|e| (e.key, e.width, e.height))
            .hash(&mut h);
        let mut temporal = DefaultHasher::new();
        let mut plan = Self::default();
        let mut air_content = DefaultHasher::new();
        if let Some(air) = s.sky_source.atmosphere() {
            let inputs = air.capture_inputs(s, r.pt_cloud_time);
            if s.celestial.automatic {
                for row in &inputs {
                    row.map(f32::to_bits).hash(&mut air_content);
                }
            }
            if inputs[5][3] > 0. {
                if let Some(key) = crate::passes::cloud_thickness::identity(s) {
                    key.hash(&mut h);
                    air.clouds.thickness_map_scale_m.to_bits().hash(&mut h);
                }
                air.sea_level_m.to_bits().hash(&mut h);
                if inputs[5][3] > 1. {
                    air.clouds.wind_mps.map(f32::to_bits).hash(&mut h);
                }
                if inputs[5][3] > 2. {
                    air.clouds.seed.hash(&mut h);
                }
            }
            if inputs[8][3] > 0. {
                if s.celestial.automatic {
                    inputs[8].map(f32::to_bits).hash(&mut temporal);
                } else {
                    inputs[8].map(f32::to_bits).hash(&mut h);
                }
                air.aurora.height_m.to_bits().hash(&mut h);
                air.aurora.speed_mps.to_bits().hash(&mut h);
                air.sea_level_m.to_bits().hash(&mut h);
                inputs[9].map(f32::to_bits).hash(&mut temporal);
            }
            // The camera and advection change the bake, not the authored source.
            inputs[0].map(f32::to_bits).hash(&mut h);
            inputs[1][0].to_bits().hash(&mut h);
            inputs[4].map(f32::to_bits).hash(&mut h);
            inputs[5][2..].iter().for_each(|v| v.to_bits().hash(&mut h));
            inputs[1][1].to_bits().hash(&mut temporal);
            inputs[5][..2]
                .iter()
                .for_each(|v| v.to_bits().hash(&mut temporal));
        }
        if let Some(g) = s.sky_source.graph() {
            let statics = if g.code.is_some() {
                0
            } else {
                crate::shader_graph::ShaderGraph::static_hash_of(&g.statics)
            };
            let variant_key = (g.uid, statics);
            let revision = if g.code.is_some() {
                g.identity_hash
            } else {
                g.identity_hash ^ s.custom_params.layout.layout_hash()
            };
            plan.variant = r
                .surface_variant_of
                .get(&variant_key)
                .copied()
                .filter(|&i| {
                    r.variant_hashes.get(&variant_key) == Some(&revision)
                        && r.surface_variants[i].sky_bake.is_some()
                        && r.surface_variants[i].error.is_none()
                });
            (variant_key, revision, g.params_key, plan.variant.is_some()).hash(&mut h);
            if let Some((_, deps)) = plan
                .variant
                .and_then(|i| r.surface_variants[i].sky_bake.as_ref())
            {
                plan.scene_history = deps.history;
                if deps.textures {
                    (
                        s.textures.gpu_change_sequence(),
                        s.textures_data.gpu_change_sequence(),
                    )
                        .hash(&mut h);
                    for layer in &s.sg_envs {
                        layer.key.hash(&mut h);
                    }
                }
                if deps.globals {
                    for word in &s.custom_params.global_words {
                        word.to_bits().hash(&mut h);
                    }
                }
                if deps.params {
                    (
                        s.time_s.to_bits(),
                        s.debug_view.scene_view().mode(),
                        s.exposure.to_bits(),
                        s.lights.len().min(crate::snapshot::MAX_POINT_LIGHTS),
                    )
                        .hash(&mut temporal);
                }
                if deps.camera {
                    s.camera
                        .position
                        .to_array()
                        .map(f32::to_bits)
                        .hash(&mut temporal);
                }
                if deps.frame || deps.history {
                    frame.hash(&mut temporal);
                }
            }
        }
        plan.source = h.finish();
        temporal.finish().hash(&mut h);
        let mut env_h = h.clone();
        air_content.finish().hash(&mut env_h);
        let panorama = env_h.finish();
        if s.celestial.enabled() {
            motion.finish().hash(&mut h);
            coarse.finish().hash(&mut env_h);
        }
        plan.key = h.finish();
        plan.env_key = if s.celestial.automatic {
            env_h.finish()
        } else {
            plan.key
        };
        // Moon/star rotations are composed analytically outside the physical sky
        // panorama. Only its sampled atmospheric input, not civil time, dirties it.
        plan.panorama_key = if s.celestial.automatic && s.sky_source.atmosphere().is_some() {
            panorama
        } else {
            plan.key
        };
        plan.probe_key = if s.celestial.automatic {
            plan.source
        } else {
            plan.key
        };
        plan
    }
}

pub fn run(ctx: &mut FrameContext) {
    let needs_probe_lut = ctx.snapshot.ssr_enabled
        && ctx.snapshot.reflection_probes_enabled
        && !ctx.snapshot.reflection_probes.is_empty();
    let bake_lut =
        !ctx.resources.brdf_lut_ready && (ctx.snapshot.env_spec_enabled || needs_probe_lut);
    let hash = ctx.resources.sky_plan.env_key;
    let bake_cube = ctx.snapshot.env_spec_enabled && Some(hash) != ctx.resources.env_spec_hash;
    if !bake_lut && !bake_cube {
        ctx.note_skip(if ctx.snapshot.env_spec_enabled {
            "env spec: source unchanged"
        } else {
            "env spec disabled"
        });
        return;
    }
    if bake_cube {
        let stamp = ctx.gpu_stamp_compute("env spec bake");
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("env spec cube"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.env_spec_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.env_spec_group(), &[]);
        // 128²/64 × 6 граней × 8 мипов; лишние нити крупных мипов
        // выходят по размеру уровня внутри шейдера.
        c.dispatch_workgroups(
            crate::resources::ENV_SPEC_SIZE / 8,
            crate::resources::ENV_SPEC_SIZE / 8,
            6 * crate::resources::ENV_SPEC_MIPS,
        );
        // A failed sky graph has a distinct negative-cache identity.
        ctx.side_effects.env_spec_hash = Some(hash);
    }
    if bake_lut {
        // Второй диспетч бейка (split-sum BRDF LUT) — отдельный пасс отчёта
        // со своей парой; имена прежних меток не меняются.
        let stamp = ctx.gpu_stamp_compute("env spec brdf lut");
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("env spec brdf lut"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.env_spec_brdf_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.env_spec_group(), &[]);
        c.dispatch_workgroups(
            crate::resources::BRDF_LUT_SIZE / 8,
            crate::resources::BRDF_LUT_SIZE / 8,
            1,
        );
        ctx.side_effects.brdf_lut_ready = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SkyInput {
        SkyInput {
            sun_dir: [0.3, 0.8, 0.1],
            sun_color: [1.0, 0.9, 0.8],
            sun_intensity: 3.0,
            sun_size: 0.005,
            ambient_sky: [0.4, 0.5, 0.7],
            ambient_ground: [0.1, 0.1, 0.12],
            sky_env_key: 0,
            sky_graph_uid: 0,
            sky_env_intensity: 1.0,
        }
    }

    #[test]
    fn sky_hash_stable_for_equal_input() {
        assert_eq!(sky_hash(&sample()), sky_hash(&sample()));
    }

    #[test]
    fn sky_hash_changes_with_each_sky_param() {
        let base = sky_hash(&sample());
        // Каждое поле по очереди — смена хэша обязательна, иначе параметр
        // молча не триггернёт перебейк.
        let mut s = sample();
        s.sun_dir = [0.31, 0.8, 0.1];
        assert_ne!(base, sky_hash(&s), "sun_dir");
        let mut s = sample();
        s.sun_color = [1.0, 0.91, 0.8];
        assert_ne!(base, sky_hash(&s), "sun_color");
        let mut s = sample();
        s.sun_intensity = 3.01;
        assert_ne!(base, sky_hash(&s), "sun_intensity");
        let mut s = sample();
        s.ambient_sky = [0.41, 0.5, 0.7];
        assert_ne!(base, sky_hash(&s), "ambient_sky");
        let mut s = sample();
        s.ambient_ground = [0.11, 0.1, 0.12];
        assert_ne!(base, sky_hash(&s), "ambient_ground");
        let mut s = sample();
        s.sky_env_key = 7;
        assert_ne!(base, sky_hash(&s), "sky_env_key");
        let mut s = sample();
        s.sky_graph_uid = 9;
        assert_ne!(base, sky_hash(&s), "sky_graph_uid");
        let mut s = sample();
        s.sky_env_intensity = 1.5;
        assert_ne!(base, sky_hash(&s), "sky_env_intensity");
    }

    #[test]
    fn sky_hash_sun_none_matches_zero_intensity_default() {
        // Солнце None в снапшоте кодируется нулевой интенсивностью:
        // два способа «нет солнца» дают один хэш (стабильность пропусков).
        let mut s = sample();
        s.sun_dir = [0.0, 1.0, 0.0];
        s.sun_color = [1.0; 3];
        s.sun_intensity = 0.0;
        let explicit = sky_hash(&s);
        let from_none = sky_hash(&SkyInput {
            sun_dir: [0.0, 1.0, 0.0],
            sun_color: [1.0; 3],
            sun_intensity: 0.0,
            ..sample()
        });
        assert_eq!(explicit, from_none);
    }
}
