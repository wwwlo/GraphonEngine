//! Запечённые данные объёма световых проб (Adaptive Probe Volume, этап 1):
//! равномерная мировая сетка, на пробу — иррадианс в SH L2 (9 коэффициентов
//! × RGB) + флаг валидности. Пишутся бейком (probe_bake у редактора),
//! читаются световым/GI-пассами через RenderSnapshot (ленивый аплоад в
//! storage-буферы ресурсов кадра). Формат файла — .gepv (крейт graphon_app,
//! probe/asset.rs); этот модуль — чистые данные, общие редактором и рендером.
//!
//! Этап 2 (мультивольюмы): сцена несёт до `MAX_PROBE_TABLE_ENTRIES` записей (объёмы/кирпичи);
//! рендер конкатенирует их SH в один буфер-атлас и отдаёт шейдерам
//! uniform-таблицу meta (по 16 f32 на вольюм, шапка 4 f32 — см.
//! `PROBE_META_FLOATS`); сэмплинг блендит перекрытия кроссфейдом
//! (`crossfade_weight`, зеркало PROBE_FADE в probes.wgsl).
//!
//! Индексация проб: `x + y·nx + z·nx·ny` (x — быстрая ось). `origin` —
//! позиция пробы (0,0,0), `spacing` — шаг сетки по осям; проба (x,y,z)
//! стоит в `origin + spacing·(x,y,z)`. Порядок 27 f32 на пробу — см.
//! `sh2_coeffs` в common.wgsl: 9 коэффициентов, каждый vec3 (rgb).

/// Иррадианс-проба: 9 SH-коэффициентов (L2) × 3 канала.
pub const SH_FLOATS_PER_PROBE: usize = 27;

/// Максимум записей uniform-таблицы meta (APV этапы 2–3): вольюмы
/// мультивольюмности + адаптивные кирпичи. Зеркало const PROBE_MAX_ENTRIES
/// в probes.wgsl — менять в обоих местах сразу.
pub const MAX_PROBE_TABLE_ENTRIES: usize = 64;

/// Число f32 на запись meta вольюма в uniform-таблице: dims/origin/spacing
/// (каждый vec4f) + sh_offset (vec4f, x = офсет первой пробы в SH-атласе).
pub const PROBE_META_FLOATS: usize = 16;

/// Размер uniform-таблицы meta проб в байтах: шапка 4 f32 (x = число
/// записей) + `MAX_PROBE_TABLE_ENTRIES` записей по `PROBE_META_FLOATS`. Зеркалит
/// struct ProbeTable в probes.wgsl — менять в обоих местах сразу.
pub const PROBE_TABLE_BYTES: usize =
    (4 + MAX_PROBE_TABLE_ENTRIES * PROBE_META_FLOATS) * std::mem::size_of::<f32>();

/// Ширина кроссфейда на стыке вольюмов (м): вес линейно 0→1 от ближайшей
/// грани бокса внутрь. Зеркало const PROBE_FADE в probes.wgsl.
pub const PROBE_FADE_METERS: f32 = 1.0;

/// Вес вольюма в кроссфейде по расстоянию до ближайшей грани бокса (м).
/// Отрицательное (точка за границей) даёт 0. Одиночный вольюм в шейдере
/// нормируется делением на сумму весов — глубоко внутри вес всегда 1.
pub fn crossfade_weight(edge_dist_m: f32) -> f32 {
    (edge_dist_m / PROBE_FADE_METERS).clamp(0.0, 1.0)
}

/// Метры от точки до ближайшей грани бокса сетки (0 на границе). `g` —
/// позиция точки в пространстве индексов проб (мировая позиция, делённая
/// на spacing); вызывающий проверяет, что точка внутри бокса.
pub fn edge_distance_m(g: [f32; 3], dims: [u32; 3], spacing: [f32; 3]) -> f32 {
    let last = [
        dims[0] as f32 - 1.0,
        dims[1] as f32 - 1.0,
        dims[2] as f32 - 1.0,
    ];
    let inside = [
        g[0].min(last[0] - g[0]) * spacing[0],
        g[1].min(last[1] - g[1]) * spacing[1],
        g[2].min(last[2] - g[2]) * spacing[2],
    ];
    inside[0].min(inside[1]).min(inside[2])
}

/// Запечённый объём проб.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeVolumeData {
    /// Число проб по осям (≥2).
    pub dims: [u32; 3],
    /// Мировая позиция пробы (0,0,0).
    pub origin: [f32; 3],
    /// Шаг сетки по осям (м).
    pub spacing: [f32; 3],
    /// SH L2 плоским списком: probe_count × 27 f32.
    pub sh: Vec<f32>,
    /// Фактические мировые позиции проб: count × 3. Совпадают с сеткой
    /// (origin + spacing·idx), кроме сдвинутых валидацией — оверлей
    /// показывает их по этим позициям, шейдеры интерполируют по сетке.
    pub pos: Vec<[f32; 3]>,
    /// Валидность проб: ложь — проба в геометрии и не вышел сдвиг; её SH
    /// уже починен dilation из соседей, флаг нужен оверлею и будущим
    /// взвешенным выборкам (пока сэмплинг трилинейный, см. common.wgsl).
    pub valid: Vec<bool>,
}

impl ProbeVolumeData {
    pub fn probe_count(&self) -> usize {
        self.dims[0] as usize * self.dims[1] as usize * self.dims[2] as usize
    }

    /// Позиция пробы в мире.
    pub fn probe_pos(&self, x: u32, y: u32, z: u32) -> [f32; 3] {
        [
            self.origin[0] + self.spacing[0] * x as f32,
            self.origin[1] + self.spacing[1] * y as f32,
            self.origin[2] + self.spacing[2] * z as f32,
        ]
    }

    /// Плоская позиция пробы (x — быстрая ось).
    pub fn index(&self, x: u32, y: u32, z: u32) -> usize {
        (x + y * self.dims[0] + z * self.dims[0] * self.dims[1]) as usize
    }

    /// Инварианты записи: размеры согласованы с числом проб. Битый .gepv
    /// отсекается ещё парсером; это — страховка для данных из бейка.
    pub fn is_consistent(&self) -> bool {
        self.probe_count() == self.sh.len() / SH_FLOATS_PER_PROBE
            && self.probe_count() == self.valid.len()
            && self.probe_count() == self.pos.len()
            && self.dims.iter().all(|&d| d >= 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ProbeVolumeData {
        ProbeVolumeData {
            dims: [3, 2, 2],
            origin: [-1.0, 0.0, 10.0],
            spacing: [1.0, 2.0, 4.0],
            sh: vec![0.0; 3 * 2 * 2 * SH_FLOATS_PER_PROBE],
            pos: vec![[0.0; 3]; 3 * 2 * 2],
            valid: vec![true; 3 * 2 * 2],
        }
    }

    #[test]
    fn index_layout_x_fast() {
        let d = sample();
        assert_eq!(d.index(0, 0, 0), 0);
        assert_eq!(d.index(2, 0, 0), 2);
        assert_eq!(d.index(0, 1, 0), 3);
        assert_eq!(d.index(0, 0, 1), 6);
        assert_eq!(d.probe_count(), 12);
    }

    #[test]
    fn probe_pos_scales_by_spacing() {
        let d = sample();
        assert_eq!(d.probe_pos(2, 1, 1), [1.0, 2.0, 14.0]);
    }

    #[test]
    fn consistency_catches_size_mismatch() {
        let mut d = sample();
        assert!(d.is_consistent());
        d.sh.pop();
        assert!(!d.is_consistent());
    }

    #[test]
    fn crossfade_weight_ramp_and_clamp() {
        assert_eq!(crossfade_weight(-0.5), 0.0);
        assert_eq!(crossfade_weight(0.0), 0.0);
        assert_eq!(crossfade_weight(PROBE_FADE_METERS * 0.5), 0.5);
        assert_eq!(crossfade_weight(PROBE_FADE_METERS), 1.0);
        assert_eq!(crossfade_weight(PROBE_FADE_METERS * 4.0), 1.0);
    }

    #[test]
    fn edge_distance_m_is_zero_at_bounds() {
        // Сетка 16×6×16, шаг 1 м: углы — 0, центр — 2.5 м до ближайшей грани.
        let dims = [16, 6, 16];
        let spacing = [1.0, 1.0, 1.0];
        assert_eq!(edge_distance_m([0.0, 0.0, 0.0], dims, spacing), 0.0);
        assert_eq!(
            edge_distance_m([15.0, 5.0, 15.0], dims, spacing),
            0.0
        );
        assert_eq!(
            edge_distance_m([7.5, 2.5, 7.5], dims, spacing),
            2.5
        );
        // Шаг 2 м по x: расстояния до граней считаются в метрах.
        let spacing2 = [2.0, 1.0, 1.0];
        assert_eq!(
            edge_distance_m([0.0, 2.5, 7.5], dims, spacing2),
            0.0
        );
    }
}
