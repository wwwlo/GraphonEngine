//! Запечённые данные объёма световых проб (Adaptive Probe Volume, этап 1):
//! равномерная мировая сетка, на пробу — иррадианс в SH L2 (9 коэффициентов
//! × RGB) + флаг валидности. Пишутся бейком (probe_bake у редактора),
//! читаются световым/GI-пассами через RenderSnapshot (ленивый аплоад в
//! storage-буферы ресурсов кадра). Формат файла — .gepv (крейт graphon_app,
//! probe/asset.rs); этот модуль — чистые данные, общие редактором и рендером.
//!
//! Индексация проб: `x + y·nx + z·nx·ny` (x — быстрая ось). `origin` —
//! позиция пробы (0,0,0), `spacing` — шаг сетки по осям; проба (x,y,z)
//! стоит в `origin + spacing·(x,y,z)`. Порядок 27 f32 на пробу — см.
//! `sh2_coeffs` в common.wgsl: 9 коэффициентов, каждый vec3 (rgb).

/// Иррадианс-проба: 9 SH-коэффициентов (L2) × 3 канала.
pub const SH_FLOATS_PER_PROBE: usize = 27;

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
}
