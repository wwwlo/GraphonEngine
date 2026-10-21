//! Эффекты EFX (ALC_EXT_EFX): параметры реверба, пресеты и эхо.
//!
//! Значения — в штатных диапазонах AL_REVERB_* / AL_ECHO_* (efx.h):
//! density/diffusion 0..1, gain 0..1, decay 0.1..20 с, hf_ratio 0.1..20,
//! задержки эха 0..0.207 с (лимит алгоритма). Пресеты — авторские, подобраны
//! «на слух по описанию»: комната/зал/пещера/стадион.

/// Пресет реверб-слота сцены. Off — эффект отвязан от слота вовсе.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReverbPreset {
    Off,
    Room,
    Hall,
    Cave,
    Stadium,
}

/// Параметры AL_EFFECT_REVERB (подмножество, которого хватает).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ReverbParams {
    pub density: f32,
    pub diffusion: f32,
    pub gain: f32,
    pub gain_hf: f32,
    pub decay_time: f32,
    pub decay_hf_ratio: f32,
    pub reflections_gain: f32,
    pub reflections_delay: f32,
    pub late_gain: f32,
    pub late_delay: f32,
    pub air_absorption_hf: f32,
    /// Room rolloff: >0 ускоряет затухание реверба с дистанцией.
    pub room_rolloff: f32,
}

/// Параметры AL_EFFECT_ECHO.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EchoParams {
    /// Задержка первого отклика, с (0..0.207 — лимит алгоритма).
    pub delay: f32,
    /// Задержка правого канала относительно левого, с.
    pub lr_delay: f32,
    /// Демпфирование хвоста 0 (не глохнет) .. 1 (глохнет мгновенно).
    pub damping: f32,
    /// Обратная связь 0..1: сколько эха возвращается в цепь.
    pub feedback: f32,
    /// Разброс между каналами -1..1.
    pub spread: f32,
}

impl Default for EchoParams {
    fn default() -> Self {
        // ≈31 м до отражателя (343 м/с × 0.09), хвост затухает за 3-4 повтора.
        Self {
            delay: 0.09,
            lr_delay: 0.01,
            damping: 0.3,
            feedback: 0.35,
            spread: 1.0,
        }
    }
}

impl EchoParams {
    /// Кламп к диапазонам алгоритма (ползунки редактора и RON доверия не таят).
    pub fn clamped(self) -> Self {
        Self {
            delay: self.delay.clamp(0.0, 0.207),
            lr_delay: self.lr_delay.clamp(0.0, 0.207),
            damping: self.damping.clamp(0.0, 1.0),
            feedback: self.feedback.clamp(0.0, 1.0),
            spread: self.spread.clamp(-1.0, 1.0),
        }
    }
}

impl ReverbPreset {
    /// Все пресеты для UI (в порядке нарастания «размера»).
    pub const ALL: [ReverbPreset; 5] = [
        ReverbPreset::Off,
        ReverbPreset::Room,
        ReverbPreset::Hall,
        ReverbPreset::Cave,
        ReverbPreset::Stadium,
    ];

    pub fn name_ru(self) -> &'static str {
        match self {
            ReverbPreset::Off => "выкл",
            ReverbPreset::Room => "комната",
            ReverbPreset::Hall => "зал",
            ReverbPreset::Cave => "пещера",
            ReverbPreset::Stadium => "стадион",
        }
    }

    /// Ключ для RON/env (регистр не важен).
    pub fn as_key(self) -> &'static str {
        match self {
            ReverbPreset::Off => "off",
            ReverbPreset::Room => "room",
            ReverbPreset::Hall => "hall",
            ReverbPreset::Cave => "cave",
            ReverbPreset::Stadium => "stadium",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        // to_lowercase (не ascii!): ключи бывают и кириллицей.
        match value.trim().to_lowercase().as_str() {
            "off" | "none" | "выкл" => Some(ReverbPreset::Off),
            "room" | "комната" => Some(ReverbPreset::Room),
            "hall" | "зал" => Some(ReverbPreset::Hall),
            "cave" | "пещера" => Some(ReverbPreset::Cave),
            "stadium" | "стадион" => Some(ReverbPreset::Stadium),
            _ => None,
        }
    }

    /// Параметры пресета; Off — None (слот без эффекта).
    pub fn params(self) -> Option<ReverbParams> {
        match self {
            ReverbPreset::Off => None,
            ReverbPreset::Room => Some(ReverbParams {
                density: 1.0,
                diffusion: 0.6,
                gain: 0.30,
                gain_hf: 0.90,
                decay_time: 0.9,
                decay_hf_ratio: 0.5,
                reflections_gain: 0.8,
                reflections_delay: 0.015,
                late_gain: 1.2,
                late_delay: 0.020,
                air_absorption_hf: 0.994,
                room_rolloff: 0.0,
            }),
            ReverbPreset::Hall => Some(ReverbParams {
                density: 1.0,
                diffusion: 0.9,
                gain: 0.28,
                gain_hf: 0.85,
                decay_time: 3.4,
                decay_hf_ratio: 0.7,
                reflections_gain: 0.7,
                reflections_delay: 0.030,
                late_gain: 1.4,
                late_delay: 0.050,
                air_absorption_hf: 0.994,
                room_rolloff: 0.0,
            }),
            ReverbPreset::Cave => Some(ReverbParams {
                density: 1.0,
                diffusion: 1.0,
                gain: 0.35,
                gain_hf: 0.55,
                decay_time: 5.5,
                decay_hf_ratio: 0.4,
                reflections_gain: 0.9,
                reflections_delay: 0.045,
                late_gain: 1.6,
                late_delay: 0.065,
                air_absorption_hf: 0.99,
                room_rolloff: 0.3,
            }),
            ReverbPreset::Stadium => Some(ReverbParams {
                density: 0.9,
                diffusion: 0.95,
                gain: 0.25,
                gain_hf: 0.80,
                decay_time: 7.5,
                decay_hf_ratio: 0.6,
                reflections_gain: 0.6,
                reflections_delay: 0.060,
                late_gain: 1.5,
                late_delay: 0.090,
                air_absorption_hf: 0.99,
                room_rolloff: 0.0,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EchoParams, ReverbParams, ReverbPreset};

    /// Диапазоны параметров EFX соблюдены всеми пресетами (efx.h):
    /// density/diffusion/gain 0..1, decay 0.1..20, hf_ratio 0.1..20,
    /// задержки неотрицательны.
    #[test]
    fn presets_within_efx_ranges() {
        for preset in ReverbPreset::ALL {
            let Some(p) = preset.params() else { continue };
            let ReverbParams {
                density,
                diffusion,
                gain,
                gain_hf,
                decay_time,
                decay_hf_ratio,
                reflections_gain,
                reflections_delay,
                late_gain,
                late_delay,
                air_absorption_hf,
                room_rolloff,
            } = p;
            assert!((0.0..=1.0).contains(&density), "{preset:?} density");
            assert!((0.0..=1.0).contains(&diffusion), "{preset:?} diffusion");
            assert!((0.0..=1.0).contains(&gain), "{preset:?} gain");
            assert!((0.0..=1.0).contains(&gain_hf), "{preset:?} gain_hf");
            assert!((0.1..=20.0).contains(&decay_time), "{preset:?} decay");
            assert!(
                (0.1..=20.0).contains(&decay_hf_ratio),
                "{preset:?} hf_ratio"
            );
            assert!((0.0..=3.16).contains(&reflections_gain), "{preset:?} refl");
            assert!(reflections_delay >= 0.0 && reflections_delay <= 0.3);
            assert!((0.0..=3.16).contains(&late_gain), "{preset:?} late");
            assert!(late_delay >= 0.0 && late_delay <= 0.1);
            assert!((0.9..=1.0).contains(&air_absorption_hf), "{preset:?} air");
            assert!((0.0..=10.0).contains(&room_rolloff), "{preset:?} rolloff");
        }
    }

    /// Ключи туда-обратно; неизвестный ключ — None.
    #[test]
    fn preset_keys_round_trip() {
        for preset in ReverbPreset::ALL {
            assert_eq!(ReverbPreset::parse(preset.as_key()), Some(preset));
        }
        assert_eq!(ReverbPreset::parse("ПЕЩЕРА"), Some(ReverbPreset::Cave));
        assert_eq!(ReverbPreset::parse("баня"), None);
    }

    /// Кламп эха: лимит задержки 0.207 с и диапазоны долей.
    #[test]
    fn echo_clamps_to_algorithm_limits() {
        let wild = EchoParams {
            delay: 5.0,
            lr_delay: -1.0,
            damping: 3.0,
            feedback: -0.5,
            spread: 9.0,
        };
        let c = wild.clamped();
        assert_eq!(c.delay, 0.207);
        assert_eq!(c.lr_delay, 0.0);
        assert_eq!(c.damping, 1.0);
        assert_eq!(c.feedback, 0.0);
        assert_eq!(c.spread, 1.0);
    }
}
