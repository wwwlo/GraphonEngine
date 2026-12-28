//! Рендер-переключатели как настройки редактора: снимок/восстановление
//! глобальных тоглов главного окна и debug-режима кадра. Загрузка сцены
//! ставит их в константы (load.rs) — редактор возвращает сохранённые
//! значения на старте и при смене сцены (App::sync_settings).
//!
//! (механический аналог world/camera.rs для секции render в
//! editor_settings.yaml)

use super::*;

use crate::editor_settings::RenderPrefs;

impl World {
    /// An explicit scene edit, unlike applying the migration fallback in old render preferences.
    pub fn set_global_fog_enabled(&mut self, enabled: bool) {
        self.fog_enabled = enabled;
        self.fog_authored.global_enabled = Some(enabled);
    }

    /// Снимок рендер-переключателей для настроек редактора.
    pub fn render_prefs(&self) -> RenderPrefs {
        RenderPrefs {
            shadows_enabled: self.shadows_enabled,
            glass_enabled: self.glass_enabled,
            transparency_mode: self.transparency_mode,
            glass_depth_enabled: self.glass_depth_enabled,
            ssr_enabled: self.ssr_enabled,
            ssr_temporal_enabled: self.ssr_temporal_enabled,
            ssr_roughness_threshold: self.ssr_roughness_threshold,
            reflection_probes_enabled: self.reflection_probes_enabled,
            env_spec_enabled: self.env_spec_enabled,
            planar_reflections_enabled: self.planar_reflections_enabled,
            planar_plane_y: self.planar_plane_y,
            planar_plane_normal: [
                self.planar_plane_normal.x,
                self.planar_plane_normal.y,
                self.planar_plane_normal.z,
            ],
            planar_reflection_scale: self.planar_reflection_scale,
            planar_shadows_enabled: self.planar_shadows_enabled,
            cas_enabled: self.cas_enabled,
            shadow_taa_enabled: self.shadow_taa_enabled,
            bloom_enabled: self.bloom_enabled,
            dof_enabled: self.dof_enabled,
            dlaa_enabled: self.dlaa_enabled,
            smaa_enabled: self.smaa_enabled,
            flares_enabled: self.flares_enabled,
            auto_exposure_enabled: self.auto_exposure_enabled,
            fog_enabled: self.legacy_fog_pref,
            taa_enabled: self.taa_enabled,
            taa_history_alpha: self.taa_history_alpha,
            render_scale: self.render_scale,
            pt_denoise_enabled: self.pt_denoise_enabled,
            pt_accum_enabled: self.pt_accum_enabled,
            pt_reset_gi_switch: self.pt_reset_gi_switch,
            pt_reset_lights: self.pt_reset_lights,
            pt_reset_camera: self.pt_reset_camera,
            pt_temporal_enabled: self.pt_temporal_enabled,
            pt_temporal_max_frames: self.pt_temporal_max_frames,
            pt_outlier_sigmas: self.pt_outlier_sigmas,
            particles_enabled: self.particles_enabled,
            vsync: self.vsync.key().to_string(),
            output_depth: self.output_depth.key().to_string(),
            max_fps: self.max_fps,
            gi_mode: self.gi_mode.as_key().to_string(),
            gi_accum_enabled: self.gi_accum_enabled,
            directional_gi: self.directional_gi,
            ssrtgi: self.ssrtgi.sanitized(),
            ray_backend: self.ray_backend,
            debug_view: self.debug_view.as_str().to_string(),
            gbuffer_normals: self.normals_mode.as_key().to_string(),
        }
    }

    /// Восстановление снимка (старт редактора, смена сцены). Неизвестная
    /// строка gi/debug-view оставляет текущее значение — секция из будущей
    /// версии или чужой руки не ломает старт.
    pub fn apply_render_prefs(&mut self, prefs: &RenderPrefs) {
        self.shadows_enabled = prefs.shadows_enabled;
        self.glass_enabled = prefs.glass_enabled;
        self.transparency_mode = prefs.transparency_mode;
        self.glass_depth_enabled = prefs.glass_depth_enabled;
        self.ssr_enabled = prefs.ssr_enabled;
        self.ssr_temporal_enabled = prefs.ssr_temporal_enabled;
        self.ssr_roughness_threshold = if prefs.ssr_roughness_threshold.is_finite() {
            prefs.ssr_roughness_threshold.clamp(0.0, 1.0)
        } else {
            graphon_render::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD
        };
        self.reflection_probes_enabled = prefs.reflection_probes_enabled;
        self.env_spec_enabled = prefs.env_spec_enabled;
        self.planar_reflections_enabled = prefs.planar_reflections_enabled;
        self.planar_plane_y = prefs.planar_plane_y;
        // Нормаль: мусор/нуль — норма не важна, рендер нормирует сам.
        self.planar_plane_normal = glam::vec3(
            prefs.planar_plane_normal[0],
            prefs.planar_plane_normal[1],
            prefs.planar_plane_normal[2],
        );
        self.planar_reflection_scale = prefs.planar_reflection_scale;
        self.planar_shadows_enabled = prefs.planar_shadows_enabled;
        self.cas_enabled = prefs.cas_enabled;
        self.shadow_taa_enabled = prefs.shadow_taa_enabled;
        self.bloom_enabled = prefs.bloom_enabled;
        self.dof_enabled = prefs.dof_enabled;
        self.dlaa_enabled = prefs.dlaa_enabled;
        self.smaa_enabled = prefs.smaa_enabled;
        self.flares_enabled = prefs.flares_enabled;
        self.auto_exposure_enabled = prefs.auto_exposure_enabled;
        self.legacy_fog_pref = prefs.fog_enabled;
        self.fog_enabled = self
            .fog_authored
            .global_enabled
            .unwrap_or(prefs.fog_enabled);
        self.taa_enabled = prefs.taa_enabled;
        self.taa_history_alpha = prefs.taa_history_alpha;
        // Масштаб кадра: NaN/0/мусор — натив; кламп диапазона 0.25..2.0 —
        // на потреблении (renderer_service::render).
        self.render_scale = if prefs.render_scale.is_finite() && prefs.render_scale > 0.0 {
            prefs.render_scale
        } else {
            1.0
        };
        self.pt_denoise_enabled = prefs.pt_denoise_enabled;
        self.pt_accum_enabled = prefs.pt_accum_enabled;
        self.pt_reset_gi_switch = prefs.pt_reset_gi_switch;
        self.pt_reset_lights = prefs.pt_reset_lights;
        self.pt_reset_camera = prefs.pt_reset_camera;
        self.pt_temporal_enabled = prefs.pt_temporal_enabled;
        self.pt_temporal_max_frames = prefs.pt_temporal_max_frames;
        self.pt_outlier_sigmas = prefs.pt_outlier_sigmas;
        self.particles_enabled = prefs.particles_enabled;
        if let Some(v) = VSync::from_key(&prefs.vsync) {
            self.vsync = v;
        }
        if let Some(d) = graphon_gfx::OutputDepth::from_key(&prefs.output_depth) {
            self.output_depth = d;
        }
        // Файл — граница доверия: слайдер клампит 0..=360, загрузчик — нет.
        // Мусор за диапазоном (1000, −5) и NaN клампятся; NaN вдобавок
        // ломает дифф-отправку (NaN ≠ NaN — задание летит каждый кадр).
        self.max_fps = if prefs.max_fps.is_finite() {
            prefs.max_fps.clamp(0.0, 360.0)
        } else {
            0.0
        };
        if let Some(gi) = GiMode::parse(&prefs.gi_mode) {
            self.gi_mode = gi;
        }
        self.gi_accum_enabled = prefs.gi_accum_enabled;
        self.directional_gi = prefs.directional_gi.sanitized();
        self.ssrtgi = prefs.ssrtgi.sanitized();
        // Legacy settings may still name the disabled Software Triangles option.
        self.ray_backend = graphon_render::raytracing::RayTracingBackend::Proxy;
        if let Some(v) = DebugView::ALL
            .iter()
            .copied()
            .find(|v| v.as_str() == prefs.debug_view)
        {
            self.debug_view = v;
        }
        // Режим нормалей GBuffer1: неизвестный ключ (файл из будущей версии)
        // оставляет текущий. Смена доезжает до рендера снапшотом —
        // renderer_service дергает ensure_gbuffer_normals_mode.
        if let Some(m) =
            graphon_render::passes::gbuffer::NormalsMode::from_key(&prefs.gbuffer_normals)
        {
            self.normals_mode = m;
        }
    }
}
