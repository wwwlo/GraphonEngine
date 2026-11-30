//! Waveform-превью и трим-регион звука (тело ноды PlaySound/PlaySoundLoop).
//!
//! PCM уже decoded в RAM (graphon_audio::AudioLibrary — hound/Symphonia на
//! импорте) — огибающая считается один раз на (ключ, поколение библиотеки)
//! и кэшируется; стрип рисует painter'ом (по образцу инспектора частиц /
//! anim_editor), ручки тримa — `ui.interact`-прямоугольники с драгом.

use std::collections::HashMap;
use std::rc::Rc;

use graphon_audio::buffer::{AudioAsset, AudioLibrary};

/// Число бакетов огибающей: плотнее ширины стрипа не имеет смысла.
pub const ENVELOPE_BUCKETS: usize = 512;

/// Мин/макс-огибающая |сэмплов| по бакетам (микс каналов — max по модулю).
/// min/max симметричны (±пик) — огибающая рисуется залитым полигоном.
/// Чистая функция: тестируется без egui/аудиоустройства.
pub fn envelope(asset: &AudioAsset, buckets: usize) -> Vec<(f32, f32)> {
    let ch = asset.channels.max(1) as usize;
    let frames = asset.samples.len() / ch;
    let buckets = buckets.min(frames.max(1));
    let mut out = vec![(0.0f32, 0.0f32); buckets];
    if frames == 0 {
        return out;
    }
    let width = (frames / buckets).max(1);
    for (b, slot) in out.iter_mut().enumerate() {
        let beg = b * width;
        let end = ((b + 1) * width).min(frames);
        let mut peak = 0.0f32;
        for f in beg..end {
            for c in 0..ch {
                peak = peak.max(asset.samples[f * ch + c].abs());
            }
        }
        slot.1 = peak;
        slot.0 = -peak;
    }
    out
}

/// Кэш огибающих: (ключ буфера, поколение библиотеки) → бакеты. Живёт в
/// стейте панели поведения между кадрами; пере-импорт поднимает version —
/// запись пересчитывается. Кап на записи: реимпорты не плодят мусор.
#[derive(Default)]
pub struct WaveCache {
    map: HashMap<(String, u64), Rc<Vec<(f32, f32)>>>,
}

impl WaveCache {
    /// Огибающая по ключу библиотеки: None — ассет не найден (молчим,
    /// стрип не рисуем). Вычисление — один проход по PCM (~мс на минуту
    /// стерео), лениво, по первому запросу ключа.
    pub fn get(&mut self, library: &AudioLibrary, key: &str) -> Option<Rc<Vec<(f32, f32)>>> {
        let ck = (key.to_string(), library.version());
        if let Some(e) = self.map.get(&ck) {
            return Some(e.clone());
        }
        let idx = library.id_of(key)?;
        let env = Rc::new(envelope(library.asset(idx), ENVELOPE_BUCKETS));
        if self.map.len() >= 128 {
            self.map.clear();
        }
        self.map.insert(ck, env.clone());
        Some(env)
    }
}

/// Стрип waveform с ручками тримa (секунды; `(0,0)` — целиком).
/// Возвращает true, пока ручка драгается (вызывать `changed` каждый кадр
/// жеста — undo схлопывается merge_push в одну команду).
pub fn trim_strip(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    asset: &AudioAsset,
    env: &[(f32, f32)],
    trim: &mut (f32, f32),
) -> bool {
    let dur = asset.duration_secs();
    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width().max(120.0), 56.0),
        egui::Sense::click(),
    );
    let rect = response.rect;
    // Фон стрипа — тон темнее канвы ноды (вдавленная канва).
    painter.rect_filled(rect, 3.0, crate::theme::HOVER_BG);
    let label = if dur <= 0.0 || env.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "нет сэмплов",
            egui::FontId::proportional(11.0),
            crate::theme::GHOST,
        );
        return false;
    } else {
        format!("{:.2} с", dur)
    };

    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 2.0, rect.top() + 6.0),
        egui::pos2(rect.right() - 2.0, rect.bottom() - 12.0),
    );
    let mid_y = inner.center().y;
    let amp = inner.height() * 0.5;
    let x_at = |t: f32| inner.left() + (t / dur).clamp(0.0, 1.0) * inner.width();
    let t_at = |x: f32| ((x - inner.left()) / inner.width().max(1.0) * dur).clamp(0.0, dur);

    // Огибающая: верхняя кривая слева-направо, нижняя обратно — заливка.
    let n = env.len();
    let mut poly: Vec<egui::Pos2> = Vec::with_capacity(n * 2);
    for (i, &(_, mx)) in env.iter().enumerate() {
        let x = inner.left() + i as f32 / (n - 1).max(1) as f32 * inner.width();
        poly.push(egui::pos2(x, mid_y - mx.clamp(0.0, 1.0) * amp));
    }
    for (i, &(mn, _)) in env.iter().enumerate().rev() {
        let x = inner.left() + i as f32 / (n - 1).max(1) as f32 * inner.width();
        poly.push(egui::pos2(x, mid_y - mn.clamp(-1.0, 0.0) * amp));
    }
    painter.add(egui::Shape::convex_polygon(
        poly,
        crate::theme::ACCENT_FILL,
        egui::Stroke::NONE,
    ));

    // Эффективный регион: end == 0 — до конца файла.
    let end_eff = if trim.1 <= 0.0 { dur } else { trim.1.min(dur) };
    let start = trim.0.clamp(0.0, dur.max(0.0));
    // Вне региона — затемнение (что вырезано видно сразу).
    let dim = crate::theme::GHOST.gamma_multiply(0.18);
    if start > 0.0 {
        painter.rect_filled(
            egui::Rect::from_min_max(inner.min, egui::pos2(x_at(start), inner.bottom())),
            0.0,
            dim,
        );
    }
    if end_eff < dur {
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(x_at(end_eff), inner.top()), inner.max),
            0.0,
            dim,
        );
    }

    // Ручки: вертикальная линия + грипс; драг по оси X → секунды.
    let mut changed = false;
    for (which, t) in [(0u8, start), (1u8, end_eff)] {
        let x = x_at(t);
        let center = egui::pos2(x, inner.center().y);
        let hrect = egui::Rect::from_center_size(center, egui::vec2(10.0, inner.height() + 6.0));
        let hid = egui::Id::new((&id_salt, "bg_trim", which));
        let hresp = ui.interact(hrect, hid, egui::Sense::click_and_drag());
        let hot = hresp.hovered() || hresp.dragged();
        painter.line_segment(
            [
                egui::pos2(x, inner.top() - 2.0),
                egui::pos2(x, inner.bottom() + 2.0),
            ],
            egui::Stroke::new(if hot { 2.5 } else { 1.5 }, crate::theme::HIGHLIGHT),
        );
        painter.rect_filled(
            egui::Rect::from_center_size(center, egui::vec2(6.0, 12.0)),
            2.0,
            crate::theme::HIGHLIGHT,
        );
        if hresp.dragged() {
            if let Some(pos) = hresp.interact_pointer_pos() {
                let t = (t_at(pos.x) * 100.0).round() / 100.0;
                if which == 0 {
                    let cap = if trim.1 <= 0.0 { dur } else { trim.1.min(dur) };
                    trim.0 = t.min(cap - 0.01).max(0.0);
                } else {
                    let floor = trim.0.min(dur) + 0.01;
                    // Строго до конца не притягиваем: конец файла — 0.
                    trim.1 = if t >= dur - 0.005 { 0.0 } else { t.max(floor) };
                }
                changed = true;
            }
        }
    }

    // Подпись: регион + длительность (якорь для страж-тестов видимости).
    painter.text(
        egui::pos2(rect.left() + 4.0, rect.bottom() - 10.0),
        egui::Align2::LEFT_CENTER,
        format!(
            "Трим: {:.2} – {} с · {}",
            start,
            if trim.1 <= 0.0 {
                format!("{dur:.2}")
            } else {
                format!("{:.2}", trim.1.min(dur))
            },
            label,
        ),
        egui::FontId::proportional(10.0),
        crate::theme::GHOST,
    );

    // Ховер: время под курсором.
    if let Some(pos) = response.hover_pos() {
        if rect.contains(pos) {
            response.on_hover_text(format!("{:.2} с", t_at(pos.x)));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(channels: u32) -> AudioAsset {
        // 100 фреймов, 10 Гц → 10 с: пик амплитуды = индекс фрейма / 100.
        let ch = channels as usize;
        let mut samples = vec![0.0f32; 100 * ch];
        for f in 0..100 {
            for c in 0..ch {
                samples[f * ch + c] = (f as f32 / 100.0) * if c == 0 { 1.0 } else { 0.5 };
            }
        }
        AudioAsset {
            name: "т".into(),
            samples,
            freq: 10,
            channels,
        }
    }

    /// Огибающая: min/max симметричны, последний бакет — пик исходника,
    /// многоканальный микс — max по каналам.
    #[test]
    fn envelope_minmax_symmetric_and_multichannel() {
        let a = asset(2);
        let env = envelope(&a, 10);
        assert_eq!(env.len(), 10);
        assert!(env
            .iter()
            .all(|&(mn, mx)| mn == -mx && (0.0..=1.0).contains(&mx)));
        let last = env[9];
        // Фреймы 90..99: пик канала 0 = 99/100 (100-й фрейма нет — индексы
        // с нуля), канал 1 ровно вдвое ниже.
        assert!(
            (last.1 - 0.99).abs() < 1e-6,
            "пик = max по каналам: {last:?}"
        );
        assert!(
            env[4].1 <= 0.5 + 1e-6 && env[4].1 > 0.4,
            "растёт по фреймам"
        );
    }

    /// Кэш: один проход на (ключ, поколение); реимпорт (replace → новая
    /// version) пересчитывает; неизвестный ключ — None.
    #[test]
    fn wave_cache_keyed_by_version() {
        let mut lib = AudioLibrary::default();
        let (samples, freq, ch) = {
            let a = asset(1);
            (a.samples, a.freq, a.channels)
        };
        lib.push("т".into(), samples, freq, ch);
        let mut cache = WaveCache::default();
        let env1 = cache.get(&lib, "т").expect("ассет есть");
        let v1 = lib.version();
        assert!(
            Rc::ptr_eq(&env1, &cache.get(&lib, "т").unwrap()),
            "тот же Rc"
        );
        lib.replace("т", vec![0.25; 100], 10, 1);
        assert_ne!(lib.version(), v1, "реимпорт поднял поколение");
        let env2 = cache.get(&lib, "т").expect("пересчёт после реимпорта");
        assert!(!Rc::ptr_eq(&env1, &env2), "новая запись по новой версии");
        assert!(cache.get(&lib, "нет").is_none());
    }
}
