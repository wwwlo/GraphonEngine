//! Schema-driven gameplay component metadata for authorable scene objects.
//! Component definitions are project assets; neither component names nor puzzle
//! values are interpreted here. Game-specific behavior is implemented by .geb.

use super::GesRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum GameplayValue {
    Bool(bool),
    Int(i64),
    Float(f32),
    String(String),
    Vec3([f32; 3]),
    Entity(u64),
    Asset(GesRef),
    List(Vec<GameplayValue>),
    Object(BTreeMap<String, GameplayValue>),
}

impl GameplayValue {
    pub fn visit_references(&self, visit: &mut impl FnMut(&Self)) {
        match self {
            Self::Entity(_) | Self::Asset(_) => visit(self),
            Self::List(items) => items.iter().for_each(|item| item.visit_references(visit)),
            Self::Object(fields) => fields
                .values()
                .for_each(|item| item.visit_references(visit)),
            _ => {}
        }
    }

    pub fn compatible(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Float(value) => value.is_finite(),
            Self::Vec3(values) => values.iter().all(|value| value.is_finite()),
            Self::List(values) => values.iter().all(Self::valid),
            Self::Object(values) => values.values().all(Self::valid),
            Self::Bool(_) | Self::Int(_) | Self::String(_) | Self::Entity(_) | Self::Asset(_) => {
                true
            }
        }
    }
}

/// Properties are named rather than positional so adding a new field to a
/// schema does not break older .ges/.gesp authoring files.
pub type GameplayFields = BTreeMap<String, GameplayValue>;
pub type GameplayComponents = BTreeMap<String, GameplayFields>;

/// Convert only entity references from one ID space to another. IDs outside
/// the instance remain external references; numeric script properties are not IDs.
pub(crate) fn remap_script_params(
    params: &mut BTreeMap<String, crate::behavior_graph::BgValue>,
    ids: &std::collections::HashMap<u64, u64>,
) {
    for value in params.values_mut() {
        if let crate::behavior_graph::BgValue::Entity(id) = value {
            if let Some(&mapped) = ids.get(id) {
                *id = mapped;
            }
        }
    }
}

/// Instantiate prefab-local entity references with the same stable ID map
/// used for hierarchy parents. External scene references are left untouched.
pub fn remap_gameplay_entities(
    components: &GameplayComponents,
    ids: &std::collections::HashMap<u64, u64>,
) -> GameplayComponents {
    fn visit(value: &mut GameplayValue, ids: &std::collections::HashMap<u64, u64>) {
        match value {
            GameplayValue::Entity(id) => {
                if let Some(new_id) = ids.get(id) {
                    *id = *new_id;
                }
            }
            GameplayValue::List(items) => {
                for item in items {
                    visit(item, ids);
                }
            }
            GameplayValue::Object(fields) => {
                for item in fields.values_mut() {
                    visit(item, ids);
                }
            }
            _ => {}
        }
    }
    let mut result = components.clone();
    for fields in result.values_mut() {
        for value in fields.values_mut() {
            visit(value, ids);
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameplayPropertySchema {
    #[serde(default)]
    pub label: String,
    pub default: GameplayValue,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// Template item for an editable list (empty collections need this).
    #[serde(default)]
    pub element_default: Option<GameplayValue>,
}

impl GameplayPropertySchema {
    pub fn validate(&self, value: &GameplayValue) -> Result<(), String> {
        if !self.default.compatible(value) || !value.valid() {
            return Err("недопустимый тип или нечисловое значение".into());
        }
        let number = match value {
            GameplayValue::Int(number) => Some(*number as f64),
            GameplayValue::Float(number) => Some(*number as f64),
            _ => None,
        };
        if let Some(number) = number {
            if self.min.is_some_and(|min| number < min) || self.max.is_some_and(|max| number > max)
            {
                return Err("значение выходит за допустимые границы".into());
            }
        }
        if let GameplayValue::List(items) = value {
            if let Some(item) = &self.element_default {
                if items.iter().any(|value| !item.compatible(value)) {
                    return Err("элемент списка имеет неверный тип".into());
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GameplaySchema {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub properties: BTreeMap<String, GameplayPropertySchema>,
}

impl GameplaySchema {
    pub fn validate_definition(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || self.name.contains('/')
            || self.name.contains('\\')
            || self.name.contains(':')
        {
            return Err("некорректное имя компонента".into());
        }
        for (name, field) in &self.properties {
            if name.trim().is_empty() {
                return Err(format!("{}: пустое имя свойства", self.name));
            }
            if field.min.zip(field.max).is_some_and(|(lo, hi)| lo > hi) {
                return Err(format!("{}.{name}: min > max", self.name));
            }
            if field.element_default.is_some() && !matches!(field.default, GameplayValue::List(_)) {
                return Err(format!(
                    "{}.{name}: список ожидается для element_default",
                    self.name
                ));
            }
            field
                .validate(&field.default)
                .map_err(|error| format!("{}.{name}: {error}", self.name))?;
        }
        Ok(())
    }

    pub fn defaults(&self) -> GameplayFields {
        self.properties
            .iter()
            .map(|(name, spec)| (name.clone(), spec.default.clone()))
            .collect()
    }

    /// Older component values stay valid when a schema gains fields. Extra
    /// unknown properties remain untouched so a newer schema can round trip.
    pub fn validate(&self, values: &GameplayFields) -> Result<(), String> {
        for (name, spec) in &self.properties {
            if let Some(value) = values.get(name) {
                spec.validate(value)
                    .map_err(|error| format!("{name}: {error}"))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct GameplaySchemaRegistry {
    pub schemas: BTreeMap<String, GameplaySchema>,
}

impl GameplaySchemaRegistry {
    pub fn load_dir(dir: &Path) -> Result<Self, String> {
        let mut registry = Self::default();
        if !dir.is_dir() {
            return Ok(registry);
        }
        let mut files = std::fs::read_dir(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        files.sort();
        for path in files {
            if path.extension().and_then(|part| part.to_str()) != Some("gcs") {
                continue;
            }
            let source = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let schema: GameplaySchema = serde_yaml_ng::from_str(&source)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            schema
                .validate_definition()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if registry
                .schemas
                .insert(schema.name.clone(), schema)
                .is_some()
            {
                return Err(format!("дублирующаяся схема в {}", path.display()));
            }
        }
        Ok(registry)
    }

    pub fn instantiate(&self, name: &str) -> Option<GameplayFields> {
        self.schemas.get(name).map(GameplaySchema::defaults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_round_trip_maintains_user_components_and_typed_references() {
        let yaml = r#"
name: CombinationLock
label: Комбинационный замок
properties:
  code:
    default: {kind: string, data: "1234"}
  door:
    default: {kind: entity, data: 0}
  attempts:
    default: {kind: int, data: 0}
    min: 0
    max: 10
  items:
    default: {kind: list, data: []}
    element_default: {kind: asset, data: {uid: 0, path: ""}}
"#;
        let schema: GameplaySchema = serde_yaml_ng::from_str(yaml).unwrap();
        schema.validate_definition().unwrap();
        let mut fields = schema.defaults();
        fields.insert("door".into(), GameplayValue::Entity(2002));
        fields.insert("attempts".into(), GameplayValue::Int(7));
        fields.insert(
            "items".into(),
            GameplayValue::List(vec![GameplayValue::Asset(GesRef {
                uid: 987,
                path: "assets/items/key.gprefab".into(),
            })]),
        );
        schema.validate(&fields).unwrap();
        let text = serde_yaml_ng::to_string(&fields).unwrap();
        let loaded: GameplayFields = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(loaded, fields);
        fields.insert("attempts".into(), GameplayValue::Int(11));
        assert!(schema.validate(&fields).is_err());
    }

    #[test]
    fn prefab_entity_remap_preserves_external_refs_and_nested_lists() {
        let authored = GameplayComponents::from([(
            "Custom".into(),
            GameplayFields::from([
                ("inside".into(), GameplayValue::Entity(12)),
                ("outside".into(), GameplayValue::Entity(9999)),
                (
                    "list".into(),
                    GameplayValue::List(vec![
                        GameplayValue::Entity(12),
                        GameplayValue::Entity(9999),
                    ]),
                ),
            ]),
        )]);
        let map = std::collections::HashMap::from([(12, 4012)]);
        let instantiated = remap_gameplay_entities(&authored, &map);
        let fields = &instantiated["Custom"];
        assert_eq!(fields["inside"], GameplayValue::Entity(4012));
        assert_eq!(fields["outside"], GameplayValue::Entity(9999));
        assert_eq!(
            fields["list"],
            GameplayValue::List(vec![
                GameplayValue::Entity(4012),
                GameplayValue::Entity(9999),
            ])
        );
        assert_eq!(authored["Custom"]["inside"], GameplayValue::Entity(12));
    }

    #[test]
    fn new_schema_field_does_not_invalidate_old_component() {
        let schema = GameplaySchema {
            name: "Custom".into(),
            label: String::new(),
            description: String::new(),
            properties: BTreeMap::from([(
                "new_field".into(),
                GameplayPropertySchema {
                    label: String::new(),
                    default: GameplayValue::Bool(true),
                    min: None,
                    max: None,
                    element_default: None,
                },
            )]),
        };
        schema.validate(&GameplayFields::new()).unwrap();
    }
}
