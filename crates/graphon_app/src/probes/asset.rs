//! Ассет объёма световых проб `.gepv`: запечённые SH L2 + маска валидности.
//!
//! Формат нативный, как `.genav`: YAML-заголовок (тег `kind`, версия,
//! геометрия сетки) + hex-payload: маска валидности (4 проби на символ, как
//! `walk` у навмеша) и SH-коэффициенты (f32 little-endian, 2 hex-символа
//! на байт). Текстовая форма держит ассеты в git-диффах; цена — ~2× размер
//! против бинаря.
//! shortcut: текстовый hex в ~2× тяжелее бинарной записи — при сетках
//! >32k проб (SH > 3,5 МБ) мигрировать на бинарный сектор после YAML.
//!
//! Версии: **1** — этап 1, одна равномерная сетка (поля dims/origin/
//! spacing/valid/pos/sh на верхнем уровне); **2** — этап 3, адаптивные
//! брики: верхнеуровневые поля не пишутся, данные — в списке `bricks`
//! (каждый кирпич — прямоугольная под-сетка, запись таблицы meta рантайма).
//! Читатель принимает обе версии: v1 разворачивается в один кирпич.

use graphon_render::probe::{ProbeVolumeData, SH_FLOATS_PER_PROBE};
use serde::{Deserialize, Serialize};

use crate::nav::asset::{pack_walk, unpack_walk};

/// Текущая версия формата .gepv (2 — адаптивные брики этапа 3).
pub const GEPV_VERSION: u32 = 2;

/// Один кирпич .gepv v2: прямоугольная равномерная под-сетка проб.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct GepvBrick {
    /// Число проб по осям (≥2).
    pub dims: [u32; 3],
    /// Мировая позиция пробы (0,0,0).
    pub origin: [f32; 3],
    /// Шаг сетки по осям (м).
    pub spacing: [f32; 3],
    /// Валидность проб, 4 на hex-символ (как `walk` у .genav).
    pub valid: String,
    /// Фактические мировые позиции проб (с учётом сдвига валидацией):
    /// probe_count × 3 f32, hex как у sh.
    pub pos: String,
    /// SH L2 плоским списком: probe_count × 27 f32 (9 коэфф × rgb),
    /// little-endian, hex (2 символа на байт).
    pub sh: String,
}

/// Ассет `.gepv` (тег `kind`, как у `.genav`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ProbeVolumeAsset {
    /// Запечённый объём световых проб: v1 — единая сетка (верхнеуровневые
    /// поля), v2 — брики (список `bricks`).
    #[serde(rename = "probe_volume")]
    ProbeVolume {
        version: u32,
        /// v1: число проб по осям (≥2). В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dims: Option<[u32; 3]>,
        /// v1: мировая позиция пробы (0,0,0). В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<[f32; 3]>,
        /// v1: шаг сетки по осям (м). В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spacing: Option<[f32; 3]>,
        /// v1: валидность проб, 4 на hex-символ. В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        valid: Option<String>,
        /// v1: фактические позиции проб (probe_count × 3 f32, hex).
        /// В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pos: Option<String>,
        /// v1: SH L2 (probe_count × 27 f32, hex). В v2 не пишется.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sh: Option<String>,
        /// v2: кирпичи объёма (базовая сетка + вставки уточнения).
        /// В v1 не пишется.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bricks: Vec<GepvBrick>,
        /// Число косинус-лучей на пробу (справочно, из окна бейка).
        #[serde(default)]
        rays_per_probe: u32,
        /// Запекался ли отскок непрямого света (справочно).
        #[serde(default)]
        bounce: bool,
    },
}

impl ProbeVolumeAsset {
    /// Каноническая запись .gepv (byte-stable диффы в git, как .genav).
    pub fn to_gepv_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gepv_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Ассет из запечённых кирпичей (обратная запись — список
    /// `ProbeVolumeData`, [0] — базовая сетка).
    pub fn to_asset(bricks: &[ProbeVolumeData], rays_per_probe: u32, bounce: bool) -> Self {
        let make = |data: &ProbeVolumeData| GepvBrick {
            dims: data.dims,
            origin: data.origin,
            spacing: data.spacing,
            valid: pack_walk(&data.valid),
            pos: pack_f32_hex(&data.pos.iter().flat_map(|p| *p).collect::<Vec<_>>()),
            sh: pack_f32_hex(&data.sh),
        };
        Self::ProbeVolume {
            version: GEPV_VERSION,
            dims: None,
            origin: None,
            spacing: None,
            valid: None,
            pos: None,
            sh: None,
            bricks: bricks.iter().map(make).collect(),
            rays_per_probe,
            bounce,
        }
    }

    /// Рантайм-данные из ассета: версия и целостность проверяются до
    /// разворачивания payload (битый файл — ошибка наружу, старый объём
    /// в мире сохраняется — как у навмеша). v1 разворачивается в один
    /// кирпич (обратная совместимость с ассетами этапа 1).
    pub fn from_asset(&self) -> Result<Vec<ProbeVolumeData>, String> {
        let Self::ProbeVolume {
            version,
            dims,
            origin,
            spacing,
            valid,
            pos,
            sh,
            bricks,
            ..
        } = self;
        match *version {
            1 => {
                let (Some(dims), Some(origin), Some(spacing), Some(valid), Some(pos), Some(sh)) =
                    (dims, origin, spacing, valid, pos, sh)
                else {
                    return Err("v1 без полей сетки (битый файл?)".to_string());
                };
                Ok(vec![decode_brick(
                    *dims, *origin, *spacing, valid, pos, sh,
                )?])
            }
            2 => {
                if bricks.is_empty() {
                    return Err("v2 без кирпичей (битый файл?)".to_string());
                }
                bricks
                    .iter()
                    .map(|b| decode_brick(b.dims, b.origin, b.spacing, &b.valid, &b.pos, &b.sh))
                    .collect()
            }
            other => Err(format!(
                "версия {other} не поддержана (ожидалась 1 или {GEPV_VERSION})"
            )),
        }
    }
}

/// Декод одной сетки/кирпича: длины hex-payload проверяются до разворачивания.
fn decode_brick(
    dims: [u32; 3],
    origin: [f32; 3],
    spacing: [f32; 3],
    valid: &str,
    pos: &str,
    sh: &str,
) -> Result<ProbeVolumeData, String> {
    let count = dims[0] as usize * dims[1] as usize * dims[2] as usize;
    if count < 8 {
        return Err(format!("сетка {dims:?} слишком мала (<8 проб)"));
    }
    let flat_pos = unpack_f32_hex(pos, count * 3)?;
    let data = ProbeVolumeData {
        dims,
        origin,
        spacing,
        sh: unpack_f32_hex(sh, count * SH_FLOATS_PER_PROBE)?,
        pos: flat_pos
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect(),
        valid: unpack_walk(valid, count)?,
    };
    if !data.is_consistent() {
        return Err("SH-payload не согласован с dims".to_string());
    }
    Ok(data)
}

/// f32-последовательность → hex (little-endian, 2 символа на байт).
pub fn pack_f32_hex(values: &[f32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(values.len() * 8);
    for &v in values {
        for b in v.to_le_bytes() {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xF) as usize] as char);
        }
    }
    out
}

/// hex → f32-последовательность. Чётная длина и точное число значений —
/// иначе ошибка (битый payload не молчит нулями).
pub fn unpack_f32_hex(s: &str, len: usize) -> Result<Vec<f32>, String> {
    let digits: Vec<u8> = s
        .chars()
        .map(|c| {
            c.to_digit(16)
                .map(|d| d as u8)
                .ok_or_else(|| format!("SH: «{c}» не hex"))
        })
        .collect::<Result<_, _>>()?;
    if digits.len() != len * 8 {
        return Err(format!(
            "SH: {} hex-символов вместо {}",
            digits.len(),
            len * 8
        ));
    }
    let mut out = Vec::with_capacity(len);
    for bytes8 in digits.chunks_exact(8) {
        // 4 байта little-endian из 8 hex-цифр.
        let byte = |i: usize| (bytes8[2 * i] << 4) | bytes8[2 * i + 1];
        out.push(f32::from_le_bytes([byte(0), byte(1), byte(2), byte(3)]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data() -> ProbeVolumeData {
        let mut sh = Vec::new();
        for i in 0..(4 * 3 * 2) {
            sh.extend_from_slice(&[
                i as f32,
                0.5,
                -1.25,
                f32::MIN_POSITIVE,
                0.0,
                1.0,
                2.0,
                3.0,
                4.0,
                5.0,
                6.0,
                7.0,
                8.0,
                9.0,
                10.0,
                11.0,
                12.0,
                13.0,
                14.0,
                15.0,
                16.0,
                17.0,
                18.0,
                19.0,
                20.0,
                21.0,
                22.0,
            ]);
        }
        ProbeVolumeData {
            dims: [4, 3, 2],
            origin: [-2.0, 0.25, 8.0],
            spacing: [0.5, 1.0, 2.0],
            sh,
            pos: (0..4 * 3 * 2)
                .map(|i| [i as f32 * 0.1, 0.2, -0.3])
                .collect(),
            valid: (0..4 * 3 * 2).map(|i| i % 5 != 3).collect(),
        }
    }

    #[test]
    fn gepv_round_trip() {
        // v2: два кирпича (база + вставка с половинным шагом).
        let base = sample_data();
        let mut fine = sample_data();
        fine.spacing = base.spacing.map(|s| s * 0.5);
        fine.origin = [0.5, 0.25, 0.0];
        let bricks = vec![base.clone(), fine.clone()];
        let a = ProbeVolumeAsset::to_asset(&bricks, 128, true);
        let s = a.to_gepv_string().unwrap();
        assert!(s.starts_with("kind: probe_volume"));
        assert!(s.contains("bricks:"), "v2 пишет список кирпичей");
        assert!(!s.contains("\ndims:"), "верхнеуровневой сетки в v2 нет");
        let b = ProbeVolumeAsset::from_gepv_str(&s).unwrap();
        assert_eq!(a, b);
        assert_eq!(b.from_asset().unwrap(), bricks);
    }

    /// v1-файлы этапа 1 (единая сетка на верхнем уровне) читаются и дают
    /// один кирпич — терраин/прозрачность не ломаются.
    #[test]
    fn gepv_v1_backward_compat() {
        let data = sample_data();
        let v1 = ProbeVolumeAsset::ProbeVolume {
            version: 1,
            dims: Some(data.dims),
            origin: Some(data.origin),
            spacing: Some(data.spacing),
            valid: Some(pack_walk(&data.valid)),
            pos: Some(pack_f32_hex(
                &data.pos.iter().flat_map(|p| *p).collect::<Vec<_>>(),
            )),
            sh: Some(pack_f32_hex(&data.sh)),
            bricks: Vec::new(),
            rays_per_probe: 64,
            bounce: false,
        };
        let text = v1.to_gepv_string().unwrap();
        assert!(text.contains("kind: probe_volume"));
        let decoded = ProbeVolumeAsset::from_gepv_str(&text)
            .unwrap()
            .from_asset()
            .unwrap();
        assert_eq!(decoded, vec![data]);
    }

    #[test]
    fn f32_hex_round_trip() {
        let v = vec![
            0.0f32,
            1.0,
            -1.0,
            f32::MIN_POSITIVE,
            1234.5678,
            f32::NEG_INFINITY,
        ];
        let packed = pack_f32_hex(&v);
        assert_eq!(packed.len(), v.len() * 8);
        assert_eq!(unpack_f32_hex(&packed, v.len()).unwrap(), v);
        assert!(unpack_f32_hex(&packed, v.len() + 1).is_err());
        assert!(unpack_f32_hex("zz", 1).is_err());
        assert!(unpack_f32_hex("0", 1).is_err());
    }

    #[test]
    fn from_asset_rejects_bad_version_and_size() {
        let data = sample_data();
        let bad_version = ProbeVolumeAsset::ProbeVolume {
            version: 99,
            dims: Some(data.dims),
            origin: Some(data.origin),
            spacing: Some(data.spacing),
            valid: Some(pack_walk(&data.valid)),
            pos: Some(pack_f32_hex(
                &data.pos.iter().flat_map(|p| *p).collect::<Vec<_>>(),
            )),
            sh: Some(pack_f32_hex(&data.sh)),
            bricks: Vec::new(),
            rays_per_probe: 64,
            bounce: false,
        };
        assert!(bad_version.from_asset().is_err());
        // v2 без кирпичей — отказ.
        let empty_v2 = ProbeVolumeAsset::ProbeVolume {
            version: GEPV_VERSION,
            dims: None,
            origin: None,
            spacing: None,
            valid: None,
            pos: None,
            sh: None,
            bricks: Vec::new(),
            rays_per_probe: 64,
            bounce: false,
        };
        assert!(empty_v2.from_asset().is_err());
    }
}
