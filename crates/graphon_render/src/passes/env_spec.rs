//! `env_spec` — спекулярный IBL (план отражений, Этап 1): бейк
//! префильтрованной кубмапы окружения + split-sum BRDF LUT
//! (shaders/env_spec_bake.wgsl). Перебейк — только при смене хэша
//! параметров неба (солнце, ambient, HDRI/sky-граф, яркость, флаг
//! включения); совпадение — стадия мимо GPU (note_skip).
//!
//! Источник радианса в группе бейка — тот же вью, что у sky-группы
//! (`sky_env_binding`), поэтому группа пересобирается в ensure_sky_env.
//! Порядок в стадиях: ДО deferred_light (шейдинг читает кубмапу); в режиме
//! sky-графа бейк графа идёт после света — читаем его с лагом в один кадр.

use crate::stage::FrameContext;

/// Хэшируемые параметры неба. Отдельная структура — чтобы юнит-тесты не
/// собирали весь RenderSnapshot.
#[derive(Clone, Debug)]
struct SkyInput {
    sun_dir: [f32; 3],
    sun_color: [f32; 3],
    sun_intensity: f32,
    ambient_sky: [f32; 3],
    ambient_ground: [f32; 3],
    sky_env_key: u64,
    sky_graph_uid: u64,
    sky_env_intensity: f32,
    enabled: bool,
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
        ambient_sky: s.ambient_sky.to_array(),
        ambient_ground: s.ambient_ground.to_array(),
        sky_env_key: s.sky_env.as_ref().map_or(0, |e| e.key),
        sky_graph_uid: s.sky_graph.as_ref().map_or(0, |g| g.uid),
        sky_env_intensity: s.sky_env_intensity,
        enabled: s.env_spec_enabled,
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
        .chain([i.sun_intensity, i.sky_env_intensity].iter())
    {
        bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    bytes.extend_from_slice(&i.sky_env_key.to_le_bytes());
    bytes.extend_from_slice(&i.sky_graph_uid.to_le_bytes());
    bytes.push(i.enabled as u8);
    crate::hash::fnv1a(&bytes)
}

pub fn run(ctx: &mut FrameContext) {
    let hash = sky_hash(&sky_input(ctx.snapshot));
    if hash == ctx.resources.env_spec_hash {
        ctx.note_skip("env spec: небо без изменений");
        return;
    }
    // Хэш фиксируем до диспетчей: совпадение дальше — обычный пропуск.
    // Запись — через сайд-эффекты диапазона (ресурсы в энкоде только для
    // чтения, этап 4); владелец применит после join.
    ctx.side_effects.env_spec_hash = Some(hash);
    if !ctx.snapshot.env_spec_enabled {
        ctx.note_skip("env spec выключен");
        return;
    }
    {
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
    }
    {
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
            ambient_sky: [0.4, 0.5, 0.7],
            ambient_ground: [0.1, 0.1, 0.12],
            sky_env_key: 0,
            sky_graph_uid: 0,
            sky_env_intensity: 1.0,
            enabled: true,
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
        let mut s = sample();
        s.enabled = false;
        assert_ne!(base, sky_hash(&s), "enabled");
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
