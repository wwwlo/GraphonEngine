//! Материал-ассет (.gmat, этап 43): полный материал как Unity .mat /
//! Unigine .mat — шейдер (опционален: .gsg/.wgsl; нет — дефолтная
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
//! Уровни, если материал назначен объекту: дефолты layout'а < значения
//! материала < оверрайды объекта (sg_params/42d).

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
    /// Необязательная классификация в project surface-каталоге (звук шагов).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub surface: String,
    /// Шейдер поверхности: .gsg-граф или рукописный .wgsl.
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
    /// Карта высот для тесселяции — линейный data-массив (как normal/MR).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_height: Option<GesRef>,
    /// Тесселяция: подразделение + выдавливание по texture_height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tess: Option<graphon_render::tess::TessSettings>,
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
    /// Сила просвета (backlight, ткань): множитель маски SSS; 1.0 —
    /// максимум (SSS_GAIN в light.wgsl). Дефолт не пишется.
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub sss_gain: f32,
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    /// Прозрачный материал (alpha blend → forward-ветка).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transparent: bool,
    /// Порог среза альфы (листва): альфа-канал альбедо-текстуры ниже
    /// порога отбрасывается (discard, opaque-ветка). 0 — выключен.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub alpha_cutoff: f32,
    /// Рендер-путь: false — deferred (gbuffer), true — forward (пасс
    /// forward_lit: shading поверх gi_applied, masked-заливка gbuffer
    /// depth/velocity/mask). Дефолт не пишется.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forward: bool,
    /// Режим среза альфы в forward-пути: false — жёсткий порог alpha_cutoff,
    /// true — hashed alpha test (Wyman'17; хэш-порог сохраняет покрытие на
    /// мипах, остаточный шум добирает TAA). Дефолт не пишется.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция в метрах, на которой покрытие
    /// альфы гасится у пересечения с чужой геометрией (hashed-растворение
    /// под TAA). 0 — выключен. Требует hashed-режим (иначе ползущая
    /// жёсткая кромка) и Z-prepass (источник глубины сцены без fade-мешей).
    /// Дефолт не пишется.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_distance: f32,
    /// Оверрайды параметров графа; пустая карта не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_params: BTreeMap<String, f32>,
    /// Keyword-ось (аналог [Toggle]/multi_compile у Unity): имена статических
    /// булевых параметров графа, которые этот материал принудительно
    /// включает. Каждый набор keywords — свой вариант пайплайнов (ключ
    /// варианта строится по статикам — отдельная ось не нужна); keyword
    /// форсит true поверх явного значения в sg_params. Пустой список
    /// не пишется.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub keywords: std::collections::BTreeSet<String>,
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
            surface: String::new(),
            shader: None,
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            albedo: [1.0; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            transparent: false,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            sg_params: BTreeMap::new(),
            custom_params: BTreeMap::new(),
            keywords: std::collections::BTreeSet::new(),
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

pub const GDM_VERSION: u32 = 1;

/// Материал декали (.gdm, этап 50b): текстуры из пулов кадра + параметры
/// каналов. Не участвует в шейдер-графах — декаль рисует фиксированный
/// shaders/decal.wgsl. Флаги blend_* соответствуют битам
/// graphon_render::snapshot::decal_blend.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DecalMaterial {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Альбедо с альфа-маской (sRGB-пул); None — цветное пятно с радиальным
    /// фейдом.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo: Option<GesRef>,
    /// Normal-карта (тангент-пространство бокса декали) — data-пул.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<GesRef>,
    /// MR-карта: G — множитель шероховатости, B — металличность — data-пул.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr: Option<GesRef>,
    /// Tint альбедо (множится на цвет декали).
    #[serde(default = "default_white3", skip_serializing_if = "is_white3")]
    pub tint: [f32; 3],
    /// Базовая непрозрачность (множится на «Плотность» декали).
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub alpha: f32,
    /// Базовая шероховатость (множится на G-канал MR-карты).
    #[serde(default = "default_half", skip_serializing_if = "is_half")]
    pub roughness: f32,
    /// Металличность без MR-карты.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub metal: f32,
    /// Блендить альбедо (RGB GBuffer0).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_albedo: bool,
    /// Блендить нормали (без normal-карты — «мокрое пятно»).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_normal: bool,
    /// Блендить шероховатость.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub blend_roughness: bool,
    /// Блендить металличность (по умолчанию выключен: металл 0 —
    /// «не трогать», включение — осознанное действие).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blend_metal: bool,
}

fn default_half() -> f32 {
    0.5
}

fn is_half(v: &f32) -> bool {
    *v == 0.5
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

impl Default for DecalMaterial {
    fn default() -> Self {
        Self {
            version: GDM_VERSION,
            name: String::new(),
            albedo: None,
            normal: None,
            mr: None,
            tint: [1.0; 3],
            alpha: 1.0,
            roughness: 0.5,
            metal: 0.0,
            blend_albedo: true,
            blend_normal: true,
            blend_roughness: true,
            blend_metal: false,
        }
    }
}

impl DecalMaterial {
    pub fn new(name: &str) -> Self {
        DecalMaterial {
            version: GDM_VERSION,
            name: name.to_string(),
            ..Default::default()
        }
    }

    pub fn to_gdm_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gdm_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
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
        mat.surface = "metal".into();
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
        assert!(text.contains("surface: metal"));
        assert!(text.contains("shader:") && text.contains("rust.gsg"));
        assert!(text.contains("textures/rust.png"));
        assert!(text.contains("texture_normal:") && text.contains("rust_normal.png"));
        assert!(text.contains("texture_mr:"));
        assert!(!text.contains("texture_emissive"), "пустой слот не пишется");
        assert!(text.contains("albedo:") && text.contains("roughness: 0.85"));
        // Дефолты не пишутся.
        assert!(
            !text.contains("metalness"),
            "дефолтный metalness не пишется"
        );
        assert!(
            !text.contains("transmission"),
            "дефолтное transmission не пишется"
        );
        assert!(
            !text.contains("sss_gain"),
            "дефолтная сила просвета не пишется"
        );
        assert!(!text.contains("transparent"), "false не пишется");
        assert!(
            !text.contains("fade_distance"),
            "нулевой mesh blend не пишется"
        );
        assert!(!text.contains("uid: 0"), "uid 0 не пишется");
        let back = GraphonMaterial::from_gmat_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gmat_string().unwrap(), text, "байт-стабильность");

        // Mesh blend: заданное значение пишется и переживает round-trip.
        let mut blended = GraphonMaterial::new("камень");
        blended.fade_distance = 0.4;
        let text = blended.to_gmat_string().unwrap();
        assert!(text.contains("fade_distance: 0.4"));
        assert_eq!(GraphonMaterial::from_gmat_str(&text).unwrap(), blended);

        // Голый материал — только версия/имя.
        let plain = GraphonMaterial::new("пустой").to_gmat_string().unwrap();
        assert!(!plain.contains("shader:") && !plain.contains("albedo:"));
        assert!(
            !plain.contains("surface:"),
            "пустая классификация не пишется"
        );
        let plain_back = GraphonMaterial::from_gmat_str(&plain).unwrap();
        assert_eq!(plain_back, GraphonMaterial::new("пустой"));
    }

    /// .gdm (50b): round-trip, дефолты не пишутся, флаги каналов едут.
    #[test]
    fn gdm_round_trip_is_canonical() {
        let mut mat = DecalMaterial::new("Кровь");
        mat.albedo = Some(GesRef {
            uid: 0,
            path: "textures/decal_blood.png".into(),
        });
        mat.normal = Some(GesRef {
            uid: 0,
            path: "textures/decal_blood_n.png".into(),
        });
        mat.tint = [0.7, 0.05, 0.05];
        mat.alpha = 0.9;
        mat.roughness = 0.35;
        mat.blend_normal = false;

        let text = mat.to_gdm_string().unwrap();
        assert!(text.contains("decal_blood.png") && text.contains("tint:"));
        assert!(!text.contains("mr:"), "пустой MR не пишется");
        assert!(!text.contains("metal"), "дефолтный металл не пишется");
        assert!(!text.contains("blend_metal"), "дефолтный флаг не пишется");
        assert!(!text.contains("blend_albedo"), "дефолтный true не пишется");
        assert!(text.contains("blend_normal: false"));
        let back = DecalMaterial::from_gdm_str(&text).unwrap();
        assert_eq!(back, mat);
        assert_eq!(back.to_gdm_string().unwrap(), text, "байт-стабильность");

        // Голый .gdm — только версия/имя, все флаги по дефолту.
        let plain = DecalMaterial::new("пустой").to_gdm_string().unwrap();
        let plain_back = DecalMaterial::from_gdm_str(&plain).unwrap();
        assert_eq!(plain_back, DecalMaterial::new("пустой"));
        assert!(plain_back.blend_albedo && plain_back.blend_roughness);
    }
}
