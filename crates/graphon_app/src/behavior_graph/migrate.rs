//! Миграция `.geb` v1 → v2 без enum-моста: узел v1 — `{id, pos, kind-тег,
//! поля варианта}`; имена полей v1 совпадают с именами параметров v2
//! (вложенные структуры — точечные ключи `fx.*`/`params.*`). Поля, не
//! объявленные в спеках реестра, — warn и пропуск: легаси-поле не должно
//! ронять компиляцию графа.

use super::bg_registry;
use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgParamValue, BgVar};

/// YAML-скаляр → значение параметра (целое — Int, с точкой — F32).
fn yaml_to_param(v: &serde_yaml_ng::Value) -> Option<BgParamValue> {
    Some(match v {
        serde_yaml_ng::Value::Bool(b) => BgParamValue::Bool(*b),
        serde_yaml_ng::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                BgParamValue::Int(i)
            } else {
                BgParamValue::F32(n.as_f64().unwrap_or(0.0) as f32)
            }
        }
        serde_yaml_ng::Value::String(s) => BgParamValue::Str(s.clone()),
        serde_yaml_ng::Value::Sequence(seq) => {
            let mut a = [0.0f32; 3];
            for (i, item) in seq.iter().take(3).enumerate() {
                a[i] = item.as_f64().unwrap_or(0.0) as f32;
            }
            BgParamValue::Vec3(a)
        }
        _ => return None,
    })
}

/// Узел v1: явные id/pos/kind + остальные поля варианта (flatten).
#[derive(serde::Deserialize)]
struct V1Node {
    id: u64,
    pos: [f32; 2],
    kind: String,
    #[serde(flatten)]
    fields: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

/// Граф v1 (конверт — те же типы, что у v2).
#[derive(serde::Deserialize)]
struct V1Graph {
    #[serde(default)]
    name: String,
    #[serde(default)]
    vars: Vec<BgVar>,
    #[serde(default)]
    nodes: Vec<V1Node>,
    #[serde(default)]
    edges: Vec<BgEdge>,
}

/// Конвертация разобранного YAML-документа v1.
pub fn from_value(probe: serde_yaml_ng::Value) -> Result<BehaviorGraph, String> {
    let g: V1Graph = serde_yaml_ng::from_value(probe).map_err(|e| format!("граф v1: {e}"))?;
    Ok(BehaviorGraph {
        version: super::BG_VERSION,
        name: g.name,
        tick_interval: 0.0,
        lod_distance: 0.0,
        lod_interval: 0.0,
        vars: g.vars,
        component_fields: Default::default(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        nodes: g.nodes.into_iter().map(node_v2).collect(),
        edges: g.edges,
    })
}

/// Узел v1 → узел v2: поля варианта — карта параметров по спекам вида.
fn node_v2(n: V1Node) -> BgNode {
    let def = bg_registry().get(&n.kind);
    let prefixes: Vec<&str> = def
        .as_ref()
        .map(|d| d.param_map_prefixes().to_vec())
        .unwrap_or_default();
    // Вид не в реестре — поля не фильтруем (компиляция скажет сама).
    let known = |name: &str| {
        def.as_ref().map_or(true, |d| {
            d.params().iter().any(|s| s.name == name)
                || prefixes.iter().any(|p| name.starts_with(p))
        })
    };
    let mut params = std::collections::BTreeMap::new();
    for (k, val) in &n.fields {
        match val {
            // Вложенные структуры (SpawnObject.params, Weapon.fx) —
            // точечные параметры `key.поле`.
            serde_yaml_ng::Value::Mapping(inner) => {
                for (k2, v2) in inner {
                    if let (Some(k2), Some(pv)) = (k2.as_str(), yaml_to_param(&v2)) {
                        let name = format!("{k}.{k2}");
                        if known(&name) {
                            params.insert(name, pv);
                        } else {
                            log::warn!(
                                "миграция v1: нода {}: поле {name} не в спеках вида «{}» — пропущено",
                                n.id,
                                n.kind
                            );
                        }
                    }
                }
            }
            serde_yaml_ng::Value::Null => {} // Option=None — дефолт
            _ => {
                if let Some(pv) = yaml_to_param(&val.clone()) {
                    if known(k) {
                        params.insert(k.clone(), pv);
                    } else {
                        log::warn!(
                            "миграция v1: нода {}: поле {k} не в спеках вида «{}» — пропущено",
                            n.id,
                            n.kind
                        );
                    }
                }
            }
        }
    }
    if def.is_none() {
        log::warn!(
            "миграция v1: вид «{}» не в реестре — нода {} скомпилируется с ошибкой",
            n.kind,
            n.id
        );
    }
    BgNode {
        id: n.id,
        pos: n.pos,
        kind: n.kind,
        params,
    }
}
