//! Процедурные тестовые звуки: демо-сцена и тесты не возят бинарные ассеты.
//!
//! Ключи вида «procedural:имя» регистрируются в библиотеке всегда
//! ([`procedural_library`]), поэтому демо-сцена со звуком работает на
//! свежей выгрузке репозитория.

use std::f32::consts::TAU;

use crate::buffer::AudioLibrary;

/// Частота дискретизации процедурных тонов.
const RATE: u32 = 44100;

/// Синус с экспоненциальным затуханием: одиночный «пинг». Затухание подобрано
/// так, чтобы к концу амплитуда ушла ниже слухового порога — цикл без щелчка.
pub fn ping(freq: f32, seconds: f32, decay_per_sec: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            (TAU * freq * t).sin() * (-decay_per_sec * t).exp()
        })
        .collect()
}

/// Циклуемый низкий гул: длина = целое число периодов, стык без щелчка.
pub fn hum(freq: f32, cycles: u32) -> Vec<f32> {
    let n = (cycles as f32 / freq * RATE as f32) as usize;
    (0..n)
        .map(|i| 0.8 * (TAU * freq * i as f32 / RATE as f32).sin())
        .collect()
}

/// Белый шум с экспоненциальным затуханием (шорох/взрыв). Детерминированный
/// LCG — воспроизводим в тестах, зависимости не нужны.
pub fn noise(seconds: f32, decay_per_sec: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    let mut state: u64 = 0xA12;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        // 24-битное равномерное в [-1; 1].
        (state >> 40) as f32 / (1 << 23) as f32 - 1.0
    };
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            next() * (-decay_per_sec * t).exp()
        })
        .collect()
}

/// Библиотека процедурных тонов (база для любой сцены).
pub fn procedural_library() -> AudioLibrary {
    let mut lib = AudioLibrary::default();
    lib.push("procedural:ping".into(), ping(660.0, 0.6, 12.0), RATE, 1);
    lib.push("procedural:hum".into(), hum(110.0, 110), RATE, 1);
    let mut rain = noise(2., 0.);
    let mut low = 0.;
    let mut high = 0.;
    for sample in &mut rain {
        low += (*sample - low) * 0.035;
        high += (*sample - high) * 0.42;
        *sample = high - low;
    }
    lib.push("procedural:rain".into(), rain, RATE, 1);
    lib.push("procedural:noise".into(), noise(0.3, 12.0), RATE, 1);
    lib
}

#[cfg(test)]
mod tests {
    use super::{hum, noise, ping, procedural_library, RATE};

    /// Длины соответствуют затребованным секундам/периодам.
    #[test]
    fn lengths_match_rate() {
        assert_eq!(ping(440.0, 0.5, 12.0).len() as u32, RATE / 2);
        assert_eq!(hum(110.0, 55).len() as u32, RATE / 2);
        assert_eq!(noise(0.25, 12.0).len() as u32, RATE / 4);
    }

    /// Пинг затухает к концу ниже 1/1000 — цикл без щелчка.
    #[test]
    fn ping_decays_to_silence() {
        let samples = ping(660.0, 0.6, 12.0);
        let tail = samples[samples.len() - 1].abs();
        assert!(tail < 0.001, "хвост {tail}");
        // Индекс 50: фаза синуса ≈ 4.7 рад (амплитудный максимум) — не
        // попадаем на нуль перехода, как случилось бы на 100-м сэмпле.
        assert!(samples[50].abs() > 0.1, "начало слышимое");
    }

    /// Гул циклится без щелчка: периоды целые, скачок на стыке — один шаг
    /// дискретизации фазы (далеко ниже слышимого щелчка).
    #[test]
    fn hum_loops_cleanly() {
        let samples = hum(110.0, 110);
        let step = (samples[0] - samples[samples.len() - 1]).abs();
        assert!(step < 0.02, "стык {step}");
    }

    /// Шум детерминирован и затухает (хвост — в пределах 5% полной шкалы:
    /// e^{-12·0.3} ≈ 0.03 амплитуды).
    #[test]
    fn noise_is_deterministic_and_decays() {
        let a = noise(0.3, 12.0);
        let b = noise(0.3, 12.0);
        assert_eq!(a, b);
        assert!(a[a.len() - 1].abs() < 0.05, "хвост {}", a[a.len() - 1]);
    }

    /// Процедурная библиотека регистрирует все три ключа.
    #[test]
    fn procedural_library_has_known_keys() {
        let lib = procedural_library();
        for key in ["procedural:ping", "procedural:hum", "procedural:noise"] {
            assert!(lib.id_of(key).is_some(), "{key}");
        }
    }
}
