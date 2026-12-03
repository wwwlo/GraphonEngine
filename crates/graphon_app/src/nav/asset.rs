//! Ассет навмеша `.genav`: формат запечённой сетки.
//!
//! Компактная сеточная форма (не явные вершины/треугольники): origin +
//! размеры сетки + hex-маска проходимости + высоты пола проходимых
//! ячеек. Треугольная сетка и соседство производные — выводятся при
//! загрузке тем же `triangulate`, что и при запекании (bake.rs), поэтому
//! файл остаётся маленьким даже для больших сцен (сотни КБ вместо
//! мегабайтов YAML-индексов). Формат нативный, как `.gecv`/`.geim`:
//! файл и есть рантайм. Каноническая запись — `to_genav_string`.

use serde::{Deserialize, Serialize};

/// Версия формата .genav. 1 — этап A (сырая триангуляция ячеек без
/// упрощения контуров). 2 — этап B: полимеш Recast (регионы → контуры →
/// выпуклые полигоны); маска и высоты хранятся по-прежнему (Y-координаты
/// и визуализация), полигонная сетка — явно. 3 — многоуровневая сетка:
/// на XZ-ячейку несколько спанов (`span_counts`), явные Y вершин
/// полимеша (`poly_vert_y`). 4 — off-mesh прыжковые связи (`links`).
/// Загрузка v1/v2/v3 не ломается.
pub const GENAV_VERSION: u32 = 4;

/// Авторская связь между двумя точками разных участков навмеша.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct NavOffMeshLink {
    pub start: [f32; 3],
    pub end: [f32; 3],
    /// Дополнительная цена перехода в A* (м/условная единица).
    #[serde(default = "def_link_cost")]
    pub cost: f32,
    #[serde(default)]
    pub bidirectional: bool,
}

fn def_link_cost() -> f32 {
    1.0
}

/// Параметры агента и сетки запекания. Хранятся в ассете — по ним
/// видно, чьим радиусом/ростом резали сетку.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct NavBakeConfig {
    /// Радиус капсулы агента (м) — задаёт эрозию сетки.
    #[serde(default = "def_radius")]
    pub radius: f32,
    /// Рост агента (м) — просвет до потолка.
    #[serde(default = "def_height")]
    pub height: f32,
    /// Максимальный уклон проходимой поверхности (градусы).
    #[serde(default = "def_slope")]
    pub max_slope_deg: f32,
    /// Максимальный подъём/спуск без прерывания пути (м).
    #[serde(default = "def_climb")]
    pub max_climb: f32,
    /// Размер ячейки сетки по XZ (м).
    #[serde(default = "def_cell_size")]
    pub cell_size: f32,
    /// Высота ячейки по Y (м) — точность растеризации.
    #[serde(default = "def_cell_height")]
    pub cell_height: f32,
    /// Минимальная площадь региона (ячейки) — меньшие сливаются с самым
    /// крупным соседом (watershed, этап B).
    #[serde(default = "def_region_min_area")]
    pub region_min_area: u32,
    /// Допуск упрощения контуров RDP (в ячейках сетки, ~1.3 как у Recast).
    #[serde(default = "def_simplify_error")]
    pub simplify_error: f32,
}

fn def_radius() -> f32 {
    0.3
}
fn def_height() -> f32 {
    1.8
}
fn def_slope() -> f32 {
    45.0
}
fn def_climb() -> f32 {
    0.4
}
fn def_cell_size() -> f32 {
    0.2
}
fn def_cell_height() -> f32 {
    0.1
}
fn def_region_min_area() -> u32 {
    20
}
fn def_simplify_error() -> f32 {
    1.3
}

impl Default for NavBakeConfig {
    fn default() -> Self {
        Self {
            radius: def_radius(),
            height: def_height(),
            max_slope_deg: def_slope(),
            max_climb: def_climb(),
            cell_size: def_cell_size(),
            cell_height: def_cell_height(),
            region_min_area: def_region_min_area(),
            simplify_error: def_simplify_error(),
        }
    }
}

/// Ассет `.genav` (тег `kind`, как у `.gecv`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NavMeshAsset {
    /// Запечённая навигационная сетка.
    #[serde(rename = "navmesh")]
    NavMesh {
        version: u32,
        config: NavBakeConfig,
        /// Мировые координаты угла сетки (минимальный x, базовый y, минимальный z).
        origin: [f32; 3],
        width: u32,
        depth: u32,
        /// Проходимость ячеек, row-major: 4 ячейки на hex-символ, биты
        /// старшие-вперёд. Длина = ceil(width*depth/4).
        walk: String,
        /// Высоты пола проходимых ячеек (мировые y), row-major, только
        /// проходимые. Порядок — как у единичных бит маски; v3 — сначала
        /// все спаны ячейки по возрастанию, затем следующая ячейка.
        floors: Vec<f32>,
        /// v3: число спанов на проходимую ячейку (в порядке единичных бит
        /// маски). Пусто — по одному спану на ячейку (формат v1/v2).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        span_counts: Vec<u32>,
        /// v3: вершины полимеша (мировые x/z, y — производная из полей).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        poly_verts: Vec<[f32; 2]>,
        /// v3: мировые y вершин полимеша, параллельно `poly_verts`
        /// (многоуровневая сетка — высота не выводится из полей ячеек).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        poly_vert_y: Vec<f32>,
        /// v2: полигоны CCW (индексы в poly_verts, ≤6 вершин).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        polys: Vec<Vec<u32>>,
        /// v2: соседний полигон за ребром e (u32::MAX — граница).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        poly_adj: Vec<Vec<u32>>,
        /// v2: регион (watershed) полигона.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        poly_region: Vec<u32>,
        /// v4: авторские прыжковые связи между участками сетки.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        links: Vec<NavOffMeshLink>,
    },
}

impl NavMeshAsset {
    /// Каноническая запись .genav (byte-stable диффы в git, как у .gecv).
    pub fn to_genav_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_genav_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }
}

/// hex-маска проходимости: pack.
pub fn pack_walk(walk: &[bool]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(walk.len() / 4 + 1);
    let mut acc = 0u8;
    let mut n = 0;
    for &w in walk {
        acc = (acc << 1) | u8::from(w);
        n += 1;
        if n == 4 {
            out.push(HEX[acc as usize] as char);
            acc = 0;
            n = 0;
        }
    }
    if n > 0 {
        out.push(HEX[(acc << (4 - n)) as usize] as char);
    }
    out
}

/// hex-маска проходимости: unpack. Длина walk должна быть width*depth.
pub fn unpack_walk(s: &str, len: usize) -> Result<Vec<bool>, String> {
    let mut out = Vec::with_capacity(len);
    for ch in s.chars() {
        let v = ch
            .to_digit(16)
            .ok_or_else(|| format!("маска: «{ch}» не hex"))? as u8;
        for b in (0..4).rev() {
            if out.len() < len {
                out.push((v >> b) & 1 != 0);
            }
        }
    }
    if out.len() != len {
        return Err(format!("маска: {} бит вместо {len}", out.len()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genav_round_trip() {
        let a = NavMeshAsset::NavMesh {
            version: GENAV_VERSION,
            config: NavBakeConfig::default(),
            origin: [-10.0, 0.0, -5.0],
            width: 7,
            depth: 5,
            walk: pack_walk(&[
                true, false, true, true, false, false, true, false, true, true, false, true, false,
                false, false, true, true, true, false, true, false, false, true, true, false, true,
                false, true, true, false, true, false, true, true, true,
            ]),
            floors: vec![
                0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.2,
            ],
            span_counts: Vec::new(),
            poly_verts: Vec::new(),
            poly_vert_y: Vec::new(),
            polys: Vec::new(),
            poly_adj: Vec::new(),
            poly_region: Vec::new(),
            links: Vec::new(),
        };
        let s = a.to_genav_string().unwrap();
        let b = NavMeshAsset::from_genav_str(&s).unwrap();
        assert_eq!(a, b);
        assert!(s.starts_with("kind: navmesh"));
    }

    #[test]
    fn walk_mask_pack_round_trip() {
        for n in [1, 3, 4, 5, 17, 64] {
            let walk: Vec<bool> = (0..n).map(|i| i % 3 != 1).collect();
            let packed = pack_walk(&walk);
            assert_eq!(unpack_walk(&packed, n).unwrap(), walk);
        }
        assert!(unpack_walk("z", 4).is_err());
        assert!(unpack_walk("f", 5).is_err());
    }

    #[test]
    fn config_defaults_deserialize() {
        let c: NavBakeConfig = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(c, NavBakeConfig::default());
    }
}
