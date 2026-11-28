//! Бленд-спейсы (этап 32d): параметрическое смешивание клипов — аналог
//! BlendSpace1D/2D Unreal, ParametricSampler CryAnimation.
//!
//! Спейс — набор сэмплов (клип + точка в 1–2 осях). Позиция параметров
//! задаёт веса сэмплов (сумма = 1):
//! • 1D — два ближайших по оси, обратная линейная интерполяция; вне
//!   диапазона — ближайший крайний (кламп);
//! • 2D — грубый перебор троек: барицентрические координаты точки в
//!   треугольнике сэмплов; все координаты в [−ε, 1+ε] — треугольник найден;
//!   иначе — ближайший сэмпл по квадрату расстояния (вне выпуклой оболочки).
//!
//! Все сэмплы играют синхронно по НОРМИРОВАННОЙ фазе (0..1 — как в UE):
//! поза спейса = Σ wᵢ·pose(клипᵢ на фазе·длительностьᵢ). Воспроизведение —
//! в [`crate::anim::AnimationController`] (ActiveSpace); ассет живёт на
//! скин-ассете (`.gesk`, блок BSPC), авторский источник — sidecar
//! `<stem>.bspace.yaml`.

use crate::anim::Clip;

/// Ось параметров спейса.
#[derive(Clone, Debug)]
pub struct BlendAxis {
    pub name: String,
    pub min: f32,
    pub max: f32,
}

/// Сэмпл спейса: клип + его точка в осях (вторая компонента не используется
/// у 1D-спейсов).
#[derive(Clone, Debug)]
pub struct BlendSample {
    /// Индекс клипа в списке скин-ассета.
    pub clip: usize,
    pub values: [f32; 2],
}

/// Бленд-спейс: параметрическое смешивание клипов скин-ассета.
#[derive(Clone, Debug)]
pub struct BlendSpace {
    pub name: String,
    /// Одна или две оси (BlendSpace1D/2D).
    pub axes: Vec<BlendAxis>,
    pub samples: Vec<BlendSample>,
    /// Авто-параметр: ось 0 = планарная скорость сущности (м/с), мир
    /// подставляет каждый кадр; ручной параметр 0 игнорируется.
    pub auto_speed: bool,
    /// Sync-группа (51f): имя фазовых часов мира (sidecar `sync_group`,
    /// блок SYNG .gesk). Спейс-член не тикает своей нормированной фазой —
    /// читает групповую (сэмплы и так играют на «общей фазе», групповая
    /// фаза их бейзлайн); отсутствующая — свой тик.
    pub sync_group: Option<String>,
}

impl BlendSpace {
    /// Длительность спейса (сек) — максимум длительностей сэмплов; фаза
    /// 0..1 маппится в каждый клип своей длительностью.
    pub fn duration(&self, clips: &[Clip]) -> f32 {
        self.samples
            .iter()
            .filter_map(|s| clips.get(s.clip))
            .map(|c| c.duration)
            .fold(0.0f32, f32::max)
    }

    /// Веса сэмплов для точки параметров (нормированная сумма = 1). Нет
    /// сэмплов — пусто.
    pub fn solve(&self, p: [f32; 2]) -> Vec<f32> {
        let mut out = Vec::new();
        self.solve_into(p, &mut out);
        out
    }

    /// Вариант горячего пути: переиспользует буфер весов активного спейса.
    pub fn solve_into(&self, p: [f32; 2], out: &mut Vec<f32>) {
        out.clear();
        if self.samples.is_empty() {
            return;
        }
        out.resize(self.samples.len(), 0.0);
        if self.axes.len() <= 1 {
            self.solve_1d_into(p[0], out);
        } else {
            self.solve_2d_into(p, out);
        }
    }

    /// 1D: два ближайших сэмпла по оси 0, обратная lerp; кламп за краями.
    fn solve_1d_into(&self, x: f32, w: &mut [f32]) {
        let mut order: Vec<usize> = (0..self.samples.len()).collect();
        order.sort_by(|&a, &b| {
            self.samples[a].values[0]
                .partial_cmp(&self.samples[b].values[0])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if x <= self.samples[order[0]].values[0] {
            w[order[0]] = 1.0;
            return;
        }
        let last = *order.last().unwrap();
        if x >= self.samples[last].values[0] {
            w[last] = 1.0;
            return;
        }
        // Первый отрезок [v[i], v[i+1]], содержащий x.
        for pair in order.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (va, vb) = (self.samples[a].values[0], self.samples[b].values[0]);
            if x >= va && x <= vb {
                w[b] = if vb > va { (x - va) / (vb - va) } else { 0.5 };
                w[a] = 1.0 - w[b];
                break;
            }
        }
    }

    /// 2D: барицентрики по троек сэмплов (грубый перебор); точка вне всех
    /// треугольников — ближайший сэмпл.
    fn solve_2d_into(&self, p: [f32; 2], out: &mut [f32]) {
        let n = self.samples.len();
        if n == 1 {
            out[0] = 1.0;
            return;
        }
        if n == 2 {
            // Отрезок: обратная lerp по проекции.
            let (a, b) = (&self.samples[0], &self.samples[1]);
            let ab = [b.values[0] - a.values[0], b.values[1] - a.values[1]];
            let ap = [p[0] - a.values[0], p[1] - a.values[1]];
            let len2 = ab[0] * ab[0] + ab[1] * ab[1];
            let t = if len2 > 1e-12 {
                ((ap[0] * ab[0] + ap[1] * ab[1]) / len2).clamp(0.0, 1.0)
            } else {
                0.5
            };
            out[0] = 1.0 - t;
            out[1] = t;
            return;
        }
        // Перебор троек: первый треугольник, содержащий точку (включая
        // границы), даёт барицентрические веса.
        for i in 0..n {
            for j in (i + 1)..n {
                for k in (j + 1)..n {
                    if let Some(w) = barycentric(
                        &self.samples[i].values,
                        &self.samples[j].values,
                        &self.samples[k].values,
                        p,
                    ) {
                        out[i] = w[0];
                        out[j] = w[1];
                        out[k] = w[2];
                        return;
                    }
                }
            }
        }
        // Вне выпуклой оболочки — ближайший сэмпл.
        let mut best = 0;
        let mut best_d = dist2(&self.samples[0].values, p);
        for (i, s) in self.samples.iter().enumerate().skip(1) {
            let d = dist2(&s.values, p);
            if d < best_d {
                best = i;
                best_d = d;
            }
        }
        out[best] = 1.0;
    }
}

/// Барицентрические координаты `p` в треугольнике abc; None — точка вне
/// (допуск ε на вырожденные треугольники по границе).
fn barycentric(a: &[f32; 2], b: &[f32; 2], c: &[f32; 2], p: [f32; 2]) -> Option<[f32; 3]> {
    let det = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if det.abs() < 1e-9 {
        return None; // вырожденный треугольник
    }
    let l1 = ((b[1] - c[1]) * (p[0] - c[0]) + (c[0] - b[0]) * (p[1] - c[1])) / det;
    let l2 = ((c[1] - a[1]) * (p[0] - c[0]) + (a[0] - c[0]) * (p[1] - c[1])) / det;
    let l3 = 1.0 - l1 - l2;
    const EPS: f32 = 1e-4;
    if l1 >= -EPS && l2 >= -EPS && l3 >= -EPS {
        Some([l1, l2, l3])
    } else {
        None
    }
}

fn dist2(a: &[f32; 2], p: [f32; 2]) -> f32 {
    let dx = a[0] - p[0];
    let dy = a[1] - p[1];
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space_1d(values: &[f32]) -> BlendSpace {
        BlendSpace {
            name: "s1".into(),
            axes: vec![BlendAxis {
                name: "x".into(),
                min: 0.0,
                max: 1.0,
            }],
            samples: values
                .iter()
                .map(|&v| BlendSample {
                    clip: 0,
                    values: [v, 0.0],
                })
                .collect(),
            auto_speed: false,
            sync_group: None,
        }
    }

    fn assert_sum_one(w: &[f32]) {
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{w:?}");
    }

    fn assert_close(a: &[f32], b: &[f32]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-3, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn solve_into_reuses_dirty_output_and_matches_solve() {
        let s = space_1d(&[0.0, 100.0, 200.0]);
        let mut out = vec![9.0; 7];
        for x in [-10.0, 0.0, 50.0, 150.0, 200.0, 300.0] {
            let expected = s.solve([x, 0.0]);
            s.solve_into([x, 0.0], &mut out);
            assert_eq!(out, expected);
        }
    }

    /// 1D: между сэмплами — обратная lerp, за краями — кламп на крайний.
    #[test]
    fn solve_1d_two_nearest_and_clamp() {
        let s = space_1d(&[0.0, 100.0, 200.0]);
        assert_close(&s.solve([50.0, 0.0]), &[0.5, 0.5, 0.0]);
        assert_close(&s.solve([150.0, 0.0]), &[0.0, 0.5, 0.5]);
        assert_close(&s.solve([-10.0, 0.0]), &[1.0, 0.0, 0.0]);
        assert_close(&s.solve([1000.0, 0.0]), &[0.0, 0.0, 1.0]);
        for x in [0.0, 7.0, 33.3, 100.0, 189.0, 200.0] {
            assert_sum_one(&s.solve([x, 0.0]));
        }
    }

    /// 2D: точка внутри треугольника — барицентрики, вне — ближайший сэмпл.
    #[test]
    fn solve_2d_barycentric_and_nearest() {
        let s = BlendSpace {
            name: "s2".into(),
            axes: vec![
                BlendAxis {
                    name: "x".into(),
                    min: 0.0,
                    max: 1.0,
                },
                BlendAxis {
                    name: "y".into(),
                    min: 0.0,
                    max: 1.0,
                },
            ],
            samples: vec![
                BlendSample {
                    clip: 0,
                    values: [0.0, 0.0],
                },
                BlendSample {
                    clip: 1,
                    values: [1.0, 0.0],
                },
                BlendSample {
                    clip: 2,
                    values: [0.0, 1.0],
                },
            ],
            auto_speed: false,
            sync_group: None,
        };
        // Центр (0.25, 0.25): веса (0.5, 0.25, 0.25).
        assert_close(&s.solve([0.25, 0.25]), &[0.5, 0.25, 0.25]);
        // Вершина — весь вес ей.
        assert_close(&s.solve([1.0, 0.0]), &[0.0, 1.0, 0.0]);
        // Вне оболочки, ближе всего к (1,0).
        assert_close(&s.solve([2.0, 0.0]), &[0.0, 1.0, 0.0]);
        assert_sum_one(&s.solve([0.3, 0.3]));
    }

    /// Пара сэмплов в 2D — отрезок (проекция с клампом).
    #[test]
    fn solve_2d_two_samples_is_segment() {
        let s = BlendSpace {
            name: "s2".into(),
            axes: vec![
                BlendAxis {
                    name: "x".into(),
                    min: 0.0,
                    max: 1.0,
                },
                BlendAxis {
                    name: "y".into(),
                    min: 0.0,
                    max: 0.0,
                },
            ],
            samples: vec![
                BlendSample {
                    clip: 0,
                    values: [0.0, 0.0],
                },
                BlendSample {
                    clip: 1,
                    values: [10.0, 0.0],
                },
            ],
            auto_speed: false,
            sync_group: None,
        };
        assert_close(&s.solve([2.5, 0.0]), &[0.75, 0.25]);
        assert_close(&s.solve([-5.0, 0.0]), &[1.0, 0.0]);
    }

    /// Длительность — максимум по сэмплам, отсутствующие клипы пропущены.
    #[test]
    fn duration_is_max_of_samples() {
        let clips = [
            Clip {
                name: "a".into(),
                duration: 1.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
            Clip {
                name: "b".into(),
                duration: 3.5,
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
        ];
        let mut s = space_1d(&[0.0]);
        s.samples = vec![
            BlendSample {
                clip: 0,
                values: [0.0, 0.0],
            },
            BlendSample {
                clip: 1,
                values: [1.0, 0.0],
            },
            BlendSample {
                clip: 9,
                values: [2.0, 0.0],
            }, // вне списка — пропуск
        ];
        assert!((s.duration(&clips) - 3.5).abs() < 1e-6);
    }
}
