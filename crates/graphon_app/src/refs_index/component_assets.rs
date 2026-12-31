//! A scene stores gameplay type names, not schema filenames. Resolve that implicit
//! dependency by its declared name, including in materialized prefab variants.
use super::{AssetRegistry, GesRef, RefsIndex, asset_rel_from_key, register_uses};
use crate::scene::{GameplayProfile, GameplaySchema, GameplayValue};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Default)]
pub(super) struct ComponentTypes {
    names: BTreeMap<String, Vec<String>>,
    linked: std::collections::BTreeSet<String>,
    ambiguous: std::collections::HashSet<u64>,
    profiles: BTreeMap<String, (String, GesRef)>,
}

impl ComponentTypes {
    pub(super) fn lookup(
        &self,
        name: &str,
        identity: Option<&GesRef>,
        registry: &AssetRegistry,
        errors: &mut Vec<String>,
    ) -> Option<String> {
        if let Some(identity) = identity {
            let path = strict_asset(registry, &self.ambiguous, identity, Some("gcs"), errors)?;
            if self.linked.contains(&path)
                && self
                    .names
                    .get(name)
                    .is_some_and(|paths| paths.len() == 1 && paths[0] == path)
            {
                return Some(path);
            }
            errors.push(format!(
                "Component {name}: UID {} is not the unique linked .gcs declaring this type",
                identity.uid
            ));
            return None;
        }
        match self.names.get(name)?.as_slice() {
            [path] if self.linked.contains(path) => None, // old data-only instance never acquires executable behavior by name
            [path] => Some(path.clone()),
            paths => {
                errors.push(format!(
                    "Ambiguous component type {name}: {}",
                    paths.join(", ")
                ));
                None
            }
        }
    }
}

impl ComponentTypes {
    pub(super) fn profile(
        &self,
        name: &str,
        owner: Option<&GesRef>,
        registry: &AssetRegistry,
        profile: &GesRef,
        errors: &mut Vec<String>,
    ) -> Option<String> {
        let path = strict_asset(registry, &self.ambiguous, profile, Some("gcp"), errors)?;
        if let Some((declared, schema)) = self.profiles.get(&path) {
            if declared != name || owner.is_none_or(|r| r.uid != schema.uid) {
                errors.push(format!(
                    "Profile {path}: schema identity does not match component {name}"
                ));
                return None;
            }
        }
        Some(path)
    }
}

/// A nonzero UID is authoritative. Never substitute a different file which
/// happens to have occupied the stored fallback path after a move.
fn strict_asset(
    registry: &AssetRegistry,
    ambiguous: &std::collections::HashSet<u64>,
    asset: &GesRef,
    extension: Option<&str>,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let path = asset_rel_from_key(&asset.path);
    let rel = if asset.uid != 0 {
        if ambiguous.contains(&asset.uid) {
            warnings.push(format!(
                "Ambiguous component dependency UID {} ({})",
                asset.uid, asset.path
            ));
            return None;
        }
        let Some(rel) = registry.path_of(asset.uid) else {
            warnings.push(format!(
                "Unknown component dependency UID {} ({})",
                asset.uid, asset.path
            ));
            return None;
        };
        // If a move left another asset at the fallback path, never follow it.
        rel.to_owned()
    } else if extension.is_some() {
        warnings.push(format!(
            "Component dependency requires an asset UID: {}",
            asset.path
        ));
        return None;
    } else {
        path?
    };
    if extension.is_some_and(|ext| {
        !Path::new(&rel)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case(ext))
    }) {
        warnings.push(format!("Wrong component asset type: {rel}"));
        return None;
    }
    Some(rel)
}

fn value_edges(
    value: &GameplayValue,
    registry: &AssetRegistry,
    ambiguous: &std::collections::HashSet<u64>,
    uses: &mut Vec<String>,
    errors: &mut Vec<String>,
) {
    value.visit_references(&mut |v| {
        if let GameplayValue::Asset(asset) = v {
            uses.extend(strict_asset(registry, ambiguous, asset, None, errors));
        }
    });
}

pub(super) fn index_component_assets(
    root: &Path,
    registry: &AssetRegistry,
    files: &[String],
    index: &mut RefsIndex,
) -> ComponentTypes {
    let mut types = ComponentTypes {
        ambiguous: registry.ambiguous_uids(),
        ..Default::default()
    };
    for rel in files {
        let p = Path::new(rel);
        let schema = p
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gcs"));
        let profile = p
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gcp"));
        if !schema && !profile {
            continue;
        }
        let mut uses = vec![];
        let mut errors = vec![];
        let read = std::fs::read_to_string(root.join(p))
            .map_err(|e| e.to_string())
            .and_then(|text| {
                if !p.starts_with("gameplay_components") {
                    return Err(
                        "Component types and profiles must be inside gameplay_components".into(),
                    );
                }
                if schema {
                    let s: GameplaySchema =
                        serde_yaml_ng::from_str(&text).map_err(|e| e.to_string())?;
                    types
                        .names
                        .entry(s.name.clone())
                        .or_default()
                        .push(rel.clone());
                    if s.behavior.is_some() {
                        types.linked.insert(rel.clone());
                    }
                    s.validate_definition()?;
                    if let Some(graph) = &s.behavior {
                        if !s.properties.is_empty() {
                            return Err("Linked schema must derive its properties from .geb".into());
                        }
                        uses.extend(strict_asset(
                            registry,
                            &types.ambiguous,
                            graph,
                            Some("geb"),
                            &mut errors,
                        ));
                    }
                    for field in s.properties.values() {
                        for v in std::iter::once(&field.default).chain(&field.element_default) {
                            value_edges(v, registry, &types.ambiguous, &mut uses, &mut errors);
                        }
                    }
                } else {
                    let p: GameplayProfile =
                        serde_yaml_ng::from_str(&text).map_err(|e| e.to_string())?;
                    p.validate_shared_values()?;
                    uses.extend(strict_asset(
                        registry,
                        &types.ambiguous,
                        &p.schema,
                        Some("gcs"),
                        &mut errors,
                    ));
                    types
                        .profiles
                        .insert(rel.clone(), (p.component.clone(), p.schema.clone()));
                    for v in p.values.values() {
                        value_edges(v, registry, &types.ambiguous, &mut uses, &mut errors);
                    }
                }
                Ok(())
            });
        if let Err(e) = read {
            errors.push(e);
        }
        index.record_component_errors(rel, errors);
        register_uses(index, rel, uses);
    }
    types
}
