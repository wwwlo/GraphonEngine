//! Source/variant increments address one owner-local attachment, never the entire list.
use super::{yaml, Delta, SceneObject};
use crate::scene::{ComponentGraphSlot, ComponentMetadata};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_yaml_ng::Value;

pub(super) trait Asset: Clone + Serialize + DeserializeOwned + PartialEq {
    fn uid(&self) -> u64;
}
impl Asset for String {
    fn uid(&self) -> u64 {
        crate::world::World::authored_component_graph_uid(self)
    }
}
impl Asset for u64 {
    fn uid(&self) -> u64 {
        *self
    }
}

/// UID is carried along with the typed asset so missing references aren't rebound by list index.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lane<T> {
    uid: u64,
    asset: T,
}

fn slots<T: Asset>(m: &ComponentMetadata, a: &[T]) -> Vec<ComponentGraphSlot> {
    let ids = a.iter().map(Asset::uid).collect::<Vec<_>>();
    m.graph_slots(&ids)
}
fn key(s: &str) -> Option<(u64, Option<u64>)> {
    let (id, old) = if let Some((id, old)) = s.split_once('.') {
        (id, Some(old.parse::<u64>().ok()?))
    } else {
        (s, None)
    };
    let id = id.parse::<u64>().ok()?;
    matches!(id >> 60, 1 | 2).then_some((id, old))
}
pub(super) fn graph_field<T: Asset>(m: &ComponentMetadata, assets: &[T], s: &str) -> Option<Value> {
    let (id, _) = key(s)?;
    let shape = slots(m, assets);
    Some(yaml(shape.iter().position(|v| v.id == id).map(|i| Lane {
        uid: shape[i].uid,
        asset: assets[i].clone(),
    })))
}
pub(super) fn write_graph_field<T: Asset>(
    m: &mut ComponentMetadata,
    assets: &mut Vec<T>,
    op: &str,
    s: &str,
    v: &Value,
) -> Option<()> {
    let (id, prior_uid) = key(s)?;
    let lane: Option<Lane<T>> = serde_yaml_ng::from_value(v.clone()).ok()?;
    if lane
        .as_ref()
        .is_some_and(|x| x.uid == 0 || x.asset.uid() != x.uid)
    {
        return None;
    }
    let mut shape = slots(m, assets);
    let at = shape.iter().position(|v| v.id == id);
    match (op, at, lane.as_ref()) {
        ("graph_add", None, Some(_)) if prior_uid.is_none() => (),
        // Idempotence is safe only when an independently inherited slot really is the same resource.
        ("graph_add", Some(i), Some(x))
            if prior_uid.is_none() && shape[i].uid == x.uid && assets[i] == x.asset =>
        {
            return Some(())
        }
        ("graph_remove", Some(i), None) | ("graph_set", Some(i), Some(_))
            if prior_uid == Some(shape[i].uid) =>
        {
            ()
        }
        ("graph_remove", None, None) if prior_uid.is_some() => return Some(()),
        ("graph_restore", _, _) => (),
        _ => return None,
    }
    match (at, lane) {
        (Some(i), Some(x)) => {
            shape[i].uid = x.uid;
            assets[i] = x.asset;
        }
        (None, Some(x)) => {
            shape.push(ComponentGraphSlot { id, uid: x.uid });
            assets.push(x.asset);
        }
        (Some(i), None) => {
            shape.remove(i);
            assets.remove(i);
        }
        (None, None) => return Some(()),
    }
    m.prefab_replace_slots(shape);
    Some(())
}
pub(super) fn diff(a: &SceneObject, b: &SceneObject, out: &mut Delta) {
    let before = slots(&a.component_metadata, &a.behavior_graph);
    let next = slots(&b.component_metadata, &b.behavior_graph);
    for v in &before {
        if !next.iter().any(|k| k.id == v.id) {
            out.push((
                format!("component/graph_remove/{}.{}", v.id, v.uid),
                Value::Null,
            ));
        }
    }
    for (i, k) in next.iter().enumerate() {
        let path = match before.iter().position(|v| v.id == k.id) {
            None => format!("component/graph_add/{}", k.id),
            Some(j) if before[j].uid != k.uid || a.behavior_graph[j] != b.behavior_graph[i] => {
                format!("component/graph_set/{}.{}", k.id, before[j].uid)
            }
            _ => continue,
        };
        out.push((
            path,
            yaml(Lane {
                uid: k.uid,
                asset: b.behavior_graph[i].clone(),
            }),
        ));
    }
}

pub(crate) fn restore_prefab_graph_order(
    dst: &mut crate::world::WorldObject,
    src: &crate::world::WorldObject,
    path: &str,
) {
    let Some((id, _)) = path.rsplit('/').next().and_then(key) else {
        return;
    };
    let inherited = src.component_metadata.graph_slots(&src.behavior_graph);
    let mut shape = dst.component_metadata.graph_slots(&dst.behavior_graph);
    let Some(from) = shape.iter().position(|v| v.id == id) else {
        return;
    };
    let Some(source) = inherited.iter().position(|v| v.id == id) else {
        return;
    };
    let entry = shape.remove(from);
    let asset = dst.behavior_graph.remove(from);
    let pos = inherited
        .iter()
        .skip(source + 1)
        .find_map(|next| shape.iter().position(|x| x.id == next.id))
        .unwrap_or(shape.len());
    dst.behavior_graph.insert(pos, asset);
    shape.insert(pos, entry);
    dst.component_metadata.prefab_replace_slots(shape);
}
