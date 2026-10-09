//! Материал-ассет (.gmat, этап 43): полный материал как Unity .mat /
//! Unigine .mat — шейдер (опционален: .gsg/.gsm/.wgsl; нет — дефолтная
//! PBR-поверхность) + текстура + PBR-значения + оверрайды параметров
//! графа + значения кастомных параметров (42d). Назначается объекту или
//! поверхности ссылкой (uid), правка ассета обновляет всех пользователей.
//!
//! Формат — канонический YAML; поля с дефолтными значениями не пишутся
//! (стабильные диффы в git):
//!
//! ```yaml
//! version: 1
//! name: Ржавый металл
//! shader:
//!   uid: 12839945678901
//!   path: shader_graphs/rust.gsg
//! texture:
//!   path: textures/rust.png
//! albedo: [0.8, 0.35, 0.2]
//! roughness: 0.85
//! params:
//!   tint: [0.9, 0.5, 0.3, 1.0]
//! ```
//!
//! Уровни, если материал назначен объекту: дефолты layout'а < цепочка .gsm
//! шейдера < значения материала < оверрайды объекта (sg_params/42d).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::scene::GesRef;
use graphon_render::shader_graph::SgParamValue;

pub const GMAT_VERSION: u32 = 1;

/// Ассет-материал: шейдер + текстура + PBR + параметры.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GraphonMaterial {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Шейдер поверхности: .gsg-граф, .gsm-инстанс или рукописный .wgsl.
    /// None — дефолтная PBR-поверхность (без шейдер-графа).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    /// Альбедо-текстура (ключ библиотеки, как texture в .ges).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GesRef>,
    /// Карта нормалей (44b, тангент-пространство) — линейный data-массив.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_normal: Option<GesRef>,
    /// Металл-шероховатость (44b): G = шероховатость, B = металличность
    /// (glTF) — линейный data-массив; скаляры ниже — множители.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_mr: Option<GesRef>,
    /// Emissive-карта (44b): RGB свечения × emissive — material-массив.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_emissive: Option<GesRef>,
    #[serde(default = "default_white3", skip_serializing_if = "is_white3")]
    pub albedo: [f32; 3],
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub roughness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub metalness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub emissive: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checker: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transmission: f32,
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    /// Прозрачный материал (alpha blend → forward-ветка).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transparent: bool,
    /// Порог среза альфы (листва): альфа-канал альбедо-текстуры ниже
    /// порога отбрасывается (discard, opaque-ветка). 0 — выключен.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub alpha_cutoff: f32,
    /// Оверрайды параметров графа; пустая карта не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_params: BTreeMap<String, f32>,
}

fn default_white3() -> [f32; 3] {
    [1.0; 3]
}

fn is_white3(v: &[f32; 3]) -> bool {
    *v == [1.0; 3]
}

fn default_one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn default_ior() -> f32 {
    1.5
}

fn is_default_ior(v: &f32) -> bool {
    *v == 1.5
}

impl Default for GraphonMaterial {
    fn default() -> Self {
        GraphonMaterial {
            version: GMAT_VERSION,
            name: String::new(),
            shader: None,
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            albedo: [1.0; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            transparent: false,
            alpha_cutoff: 0.0,
            sg_params: BTreeMap::new(),
            custom_params: BTreeMap::new(),
        }
    }
}

impl GraphonMaterial {
    pub fn new(name: &str) -> Self {
        GraphonMaterial {
            version: GMAT_VERSION,
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Каноническая форма: serde_yaml_ng + BTreeMap — байт-стабильные диффы.
    pub fn to_gmat_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gmat_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каноничность: round-trip бит-в-байт, дефолтные поля не пишутся.
    #[test]
    fn gmat_round_trip_is_canonical() {
        let mut mat = GraphonMaterial::new("Ржавый металл");
        mat.shader = Some(GesRef {
            uid: 42,
            path: "shader_graphs/rust.gsg".into(),
        });
        mat.texture = Some(GesRef {
            uid: 0,
            path: "textures/rust.png".into(),
        });
        // Карты (44b): пишутся только заданные, пустые не мусорят диффы.
        mat.texture_normal = Some(GesRef {
            uid: 7,
            path: "textures/rust_normal.png".into(),
        });
        mat.texture_mr = Some(GesRef {
            uid: 0,
            path: "textures/rust_mr.png".into(),
        });
        mat.albedo = [0.8, 0.35, 0.2];
        mat.roughness = 0.85;
        mat.sg_params
            .insert("tint".into(), SgParamValue::Scalar(0.5));
        mat.custom_params.insert("mat_g".into(), 0.4);

        let text = mat.to_gmat_string().unwrap();
        assert!(text.contains("shader:") && text.contains("rust.gsg"));
        assert!(text.contains("textures/rust.png"));
        assert!(text.contains("texture_normal:") && text.contains("rust_normal.png"));
        assert!(text.contains("texture_mr:"));
        assert!(!text.contains("texture_emissive"), "пустой слот не пишется");
        assert!(text.contains("albedo:") && text.contains("roughness: 0.85"));
        // Дефолты не пишутся.
        assert!(!text.contains("metalness"), "дефолтный metalness не пишется");
        assert!(!text.contains("transmission"), "дефолтное transmission не пишется");
        assert!(!text.contains("transparent"), "false не пишется");
        assert!(!text.contains("uid: 0"), "uid 0 не пишется");
        let back = GraphonMaterial::from_gmat_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gmat_string().unwrap(), text, "байт-стабильность");

        // Голый материал — только версия/имя.
        let plain = GraphonMaterial::new("пустой").to_gmat_string().unwrap();
        assert!(!plain.contains("shader:") && !plain.contains("albedo:"));
        let plain_back = GraphonMaterial::from_gmat_str(&plain).unwrap();
        assert_eq!(plain_back, GraphonMaterial::new("пустой"));
    }
}
