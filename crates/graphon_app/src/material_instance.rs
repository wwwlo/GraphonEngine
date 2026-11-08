//! Материал-инстанс (.gsm, SG17b): переиспользуемый ассет-оверрайд поверх
//! шейдер-графа — аналог UE MaterialInstance / Unigine .mat-оверрайдов /
//! Unity Material Variants.
//!
//! Формат — канонический YAML (BTreeMap даёт стабильный порядок в git):
//!
//! ```yaml
//! version: 1
//! name: Ржавый ящик
//! parent:
//!   uid: 12839945678901
//!   path: shader_graphs/crate.gsg
//! params:
//!   roughness: 0.85
//!   tint: [0.8, 0.35, 0.2, 1.0]
//! ```
//!
//! Слои значений параметров: дефолты корневого .gsg < цепочка .gsm
//! (ребёнок сильнее родителя) < `sg_params` сущности. Оверрайд статического
//! параметра в .gsm создаёт свою пермутацию варианта (механика SG11b).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::scene::GesRef;
use graphon_render::shader_graph::SgParamValue;

pub const GSM_VERSION: u32 = 1;

/// Ассет-инстанс: parent + карта оверрайдов.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MaterialInstance {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Родитель: .gsg-граф или другой .gsm (цепочки). uid выигрывает у пути.
    pub parent: GesRef,
    /// Оверрайды параметров; пустая карта не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d): мержится
    /// по цепочке как `params`; пустая карта не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub material_params: BTreeMap<String, f32>,
}

/// Результат резолва цепочки .gsm: корневой граф и мердж оверрайдов
/// (родитель заполняет только отсутствующие ключи — ребёнок сильнее).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMaterial {
    pub root_uid: u64,
    pub merged: BTreeMap<String, SgParamValue>,
    /// Мерж значений материального набора по той же цепочке (42d).
    pub material_params: BTreeMap<String, f32>,
}

impl MaterialInstance {
    pub fn new(name: &str, parent_uid: u64, parent_path: &str) -> Self {
        MaterialInstance {
            version: GSM_VERSION,
            name: name.to_string(),
            parent: GesRef {
                uid: parent_uid,
                path: parent_path.to_string(),
            },
            params: BTreeMap::new(),
            material_params: BTreeMap::new(),
        }
    }

    /// Каноническая форма: serde_yaml_ng + BTreeMap — байт-стабильные диффы.
    pub fn to_gsm_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_gsm_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каноничность: round-trip байт-в-байт, пустые params не пишутся,
    /// uid 0 не пишется.
    #[test]
    fn gsm_round_trip_is_canonical() {
        let mut inst = MaterialInstance::new("ящик", 0, "shader_graphs/crate.gsg");
        inst.params
            .insert("roughness".into(), SgParamValue::Scalar(0.7));
        inst.params
            .insert("tint".into(), SgParamValue::Color([0.8, 0.3, 0.1, 1.0]));
        let text = inst.to_gsm_string().unwrap();
        assert!(!text.contains("uid:"), "uid 0 не пишется: {text}");
        assert!(!text.contains("params: []"), "пустых карт нет");
        let back = MaterialInstance::from_gsm_str(&text).unwrap();
        assert_eq!(back, inst);
        assert_eq!(back.to_gsm_string().unwrap(), text, "байт-стабильность");

        // С uid: uid wins в GesRef, строка с ним.
        let with_uid = MaterialInstance::new("x", 42, "shader_graphs/x.gsg");
        let t2 = with_uid.to_gsm_string().unwrap();
        assert!(t2.contains("uid: 42"));
    }

    /// 42d: значения материального набора в .gsm — round-trip бит-в-байт,
    /// пустая карта не пишется (обратная совместимость старых ассетов).
    #[test]
    fn gsm_material_params_round_trip() {
        let mut inst = MaterialInstance::new("инстанс", 0, "shader_graphs/crate.gsg");
        inst.material_params.insert("mat_g".into(), 0.4);
        inst.material_params.insert("heat".into(), -3.5);
        let text = inst.to_gsm_string().unwrap();
        assert!(text.contains("material_params:"), "ключ записан: {text}");
        let back = MaterialInstance::from_gsm_str(&text).unwrap();
        assert_eq!(back, inst);
        assert_eq!(back.to_gsm_string().unwrap(), text, "байт-стабильность");

        let plain = MaterialInstance::new("x", 0, "shader_graphs/crate.gsg");
        let t2 = plain.to_gsm_string().unwrap();
        assert!(!t2.contains("material_params:"), "пустая карта не пишется");
        let plain_back = MaterialInstance::from_gsm_str(&t2).unwrap();
        assert!(plain_back.material_params.is_empty());
    }
}

#[cfg(test)]
mod sg22j_validation {
    use super::*;

    /// SG22j: чужие параметры инстанса — оверрайды вне корневого графа.
    #[test]
    fn unknown_instance_params_lists_stale_overrides() {
        use graphon_render::shader_graph::{SgParam, SgParamValue};
        let mut world = crate::world::World::new();
        let rel = "shader_graphs/val_t.gsg";
        let mut g = graphon_render::ShaderGraph::new_surface("val_t");
        g.params.push(SgParam {
            name: "a".into(),
            default: SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
        desc: None,
            sampler: None,
            
            count: None,
            array_defaults: Vec::new(),
            });
        let uid: u64 = 0xF3A9_0000_0000_0001;
        world.shader_graphs.insert(uid, g);
        world.shader_graph_paths.insert(uid, rel.to_string());

        let mut inst = MaterialInstance::new("инстанс", uid, rel);
        inst.params.insert("a".into(), SgParamValue::Scalar(2.0));
        inst.params
            .insert("чужой".into(), SgParamValue::Scalar(3.0));
        let unknown = world.unknown_instance_params(&inst);
        assert_eq!(unknown, vec!["чужой".to_string()], "{unknown:?}");
        // Чистка — валидно.
        inst.params.remove("чужой");
        assert!(world.unknown_instance_params(&inst).is_empty());
        // Корень не загружен — проверять нечем, пусто (не ложная тревога).
        let mut orphan = MaterialInstance::new("сирота", 0, "shader_graphs/none.gsg");
        orphan.params.insert("x".into(), SgParamValue::Scalar(1.0));
        assert!(world.unknown_instance_params(&orphan).is_empty());
    }
}
