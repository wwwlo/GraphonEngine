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
    /// Снимок рендер-переключателей для настроек редактора.
    pub fn render_prefs(&self) -> RenderPrefs {
        RenderPrefs {
            shadows_enabled: self.shadows_enabled,
            glass_enabled: self.glass_enabled,
            ssr_enabled: self.ssr_enabled,
            cas_enabled: self.cas_enabled,
            fog_enabled: self.fog_enabled,
            taa_enabled: self.taa_enabled,
            taa_history_alpha: self.taa_history_alpha,
            pt_denoise_enabled: self.pt_denoise_enabled,
            pt_temporal_enabled: self.pt_temporal_enabled,
            pt_temporal_max_frames: self.pt_temporal_max_frames,
            pt_outlier_sigmas: self.pt_outlier_sigmas,
            particles_enabled: self.particles_enabled,
            gi_mode: self.gi_mode.as_key().to_string(),
            debug_view: self.debug_view.as_str().to_string(),
        }
    }

    /// Восстановление снимка (старт редактора, смена сцены). Неизвестная
    /// строка gi/debug-view оставляет текущее значение — секция из будущей
    /// версии или чужой руки не ломает старт.
    pub fn apply_render_prefs(&mut self, prefs: &RenderPrefs) {
        self.shadows_enabled = prefs.shadows_enabled;
        self.glass_enabled = prefs.glass_enabled;
        self.ssr_enabled = prefs.ssr_enabled;
        self.cas_enabled = prefs.cas_enabled;
        self.fog_enabled = prefs.fog_enabled;
        self.taa_enabled = prefs.taa_enabled;
        self.taa_history_alpha = prefs.taa_history_alpha;
        self.pt_denoise_enabled = prefs.pt_denoise_enabled;
        self.pt_temporal_enabled = prefs.pt_temporal_enabled;
        self.pt_temporal_max_frames = prefs.pt_temporal_max_frames;
        self.pt_outlier_sigmas = prefs.pt_outlier_sigmas;
        self.particles_enabled = prefs.particles_enabled;
        if let Some(gi) = GiMode::parse(&prefs.gi_mode) {
            self.gi_mode = gi;
        }
        if let Some(v) = DebugView::ALL
            .iter()
            .copied()
            .find(|v| v.as_str() == prefs.debug_view)
        {
            self.debug_view = v;
        }
    }
}
