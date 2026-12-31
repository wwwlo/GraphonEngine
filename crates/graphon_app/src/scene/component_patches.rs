//! Field-level patches operate on the same typed payload in a .ges and a live
//! WorldObject. Unrelated overrides are never reset by copying an entire row.
use super::{FootstepRig, Interactable, SceneObject, SurfaceBindings};
use crate::world::WorldObject;
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, BTreeSet};

type Delta = Vec<(String, Value)>;
fn yaml(v: impl serde::Serialize) -> Value {
    serde_yaml_ng::to_value(v).expect("serializable component property")
}

trait Fields {
    fn field(&self, key: &str) -> Option<Value>;
    fn set(&mut self, key: &str, value: &Value) -> Option<()>;
    fn diff(&self, local: &Self, prefix: &str, delta: &mut Delta);
}

macro_rules! fields {
    ($ty:ty; $($f:ident),+) => {
        impl Fields for $ty {
            fn field(&self, key: &str) -> Option<Value> {
                match key { $(stringify!($f) => Some(yaml(&self.$f)),)+ _ => None }
            }
            fn set(&mut self,key:&str,v:&Value)->Option<()> {
                match key { $(stringify!($f) => self.$f=serde_yaml_ng::from_value(v.clone()).ok()?,)+ _=>return None }
                Some(())
            }
            fn diff(&self,local:&Self,prefix:&str,d:&mut Delta) {
                $(if self.$f!=local.$f { d.push((format!("{prefix}/{}",stringify!($f)),yaml(&local.$f))); })+
            }
        }
    }
}
fields!(Interactable; enabled,distance,action,prompt,one_shot,kind,require_var,invert_requirement,success_event,failure_event);
fields!(FootstepRig; left_bone,right_bone,min_step_speed,walk_max_speed,run_min_speed,stride_length,min_land_air_time);
fields!(SurfaceBindings; default,vertex_paint);

fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn unescape(s: &str) -> Option<String> {
    let mut name = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        name.push(if c == '~' {
            match chars.next()? {
                '0' => '~',
                '1' => '/',
                _ => return None,
            }
        } else {
            c
        });
    }
    Some(name)
}
fn keys<'a, K: Ord, V>(a: &'a BTreeMap<K, V>, b: &'a BTreeMap<K, V>) -> BTreeSet<&'a K> {
    a.keys().chain(b.keys()).collect()
}
fn set_entry<K: Ord, V: serde::de::DeserializeOwned>(
    map: &mut BTreeMap<K, V>,
    key: K,
    value: &Value,
) -> Option<()> {
    if value.is_null() {
        map.remove(&key);
    } else {
        map.insert(key, serde_yaml_ng::from_value(value.clone()).ok()?);
    }
    Some(())
}
fn optional<T: Fields + serde::Serialize + PartialEq>(
    a: &Option<T>,
    b: &Option<T>,
    whole: &str,
    prefix: &str,
    d: &mut Delta,
) {
    if a == b {
        return;
    }
    match (a, b) {
        (Some(a), Some(b)) => a.diff(b, prefix, d),
        _ => d.push((whole.into(), yaml(b))),
    }
}

pub(crate) fn component_diff(a: &SceneObject, b: &SceneObject, d: &mut Delta) {
    optional(
        &a.interactable,
        &b.interactable,
        "interactable",
        "component/interactable",
        d,
    );
    optional(
        &a.footsteps,
        &b.footsteps,
        "footsteps",
        "component/footsteps",
        d,
    );
    let (left, right) = (&a.sound_surfaces, &b.sound_surfaces);
    if left != right {
        if left.is_empty() || right.is_empty() {
            d.push(("sound_surfaces".into(), yaml(right)));
        } else {
            left.diff(right, "component/surface", d);
            for k in keys(&left.by_name, &right.by_name) {
                if left.by_name.get(k) != right.by_name.get(k) {
                    d.push((
                        format!("component/surface/name/{}", escape(k)),
                        yaml(right.by_name.get(k)),
                    ));
                }
            }
            for k in keys(&left.by_index, &right.by_index) {
                if left.by_index.get(k) != right.by_index.get(k) {
                    d.push((
                        format!("component/surface/index/{k}"),
                        yaml(right.by_index.get(k)),
                    ));
                }
            }
        }
    }
    for k in keys(&a.gameplay, &b.gameplay) {
        let path = format!("component/gameplay/{}", escape(k));
        match (a.gameplay.get(k), b.gameplay.get(k)) {
            (Some(l), Some(r)) => {
                for f in keys(l, r) {
                    if l.get(f) != r.get(f) {
                        d.push((format!("{path}/{}", escape(f)), yaml(r.get(f))));
                    }
                }
            }
            (_, current) => d.push((path, yaml(current))),
        }
    }
    for k in keys(&a.script_params, &b.script_params) {
        if a.script_params.get(k) != b.script_params.get(k) {
            d.push((
                format!("component/parameter/{}", escape(k)),
                yaml(b.script_params.get(k)),
            ));
        }
    }
    if a.component_metadata != b.component_metadata || a.behavior_graph != b.behavior_graph {
        if a.component_metadata.prefab_graphs(&a.behavior_graph)
            != b.component_metadata.prefab_graphs(&b.behavior_graph)
        {
            graph_slots::diff(a, b, d);
        }
        let names: BTreeSet<_> = a
            .component_metadata
            .profile_refs()
            .chain(b.component_metadata.profile_refs())
            .map(|(name, _)| name)
            .collect();
        for name in names {
            let new = b.component_metadata.profile(name);
            if a.component_metadata.profile(name) != new {
                d.push((format!("component/profile/{}", escape(name)), yaml(new)));
            }
        }
        let names: BTreeSet<_> = a
            .component_metadata
            .linked_schema_refs()
            .chain(b.component_metadata.linked_schema_refs())
            .map(|(name, _)| name)
            .collect();
        for name in names {
            let new = b.component_metadata.linked_schema(name);
            if a.component_metadata.linked_schema(name) != new {
                d.push((
                    format!("component/linked_schema/{}", escape(name)),
                    yaml(new),
                ));
            }
        }
        let before: BTreeSet<_> = a.component_metadata.prefab_disabled().collect();
        let after: BTreeSet<_> = b.component_metadata.prefab_disabled().collect();
        for id in before.symmetric_difference(&after) {
            d.push((format!("component/enabled/{id}"), yaml(!after.contains(id))));
        }
        let present = b.component_metadata.prefab_surface_present();
        if a.component_metadata.prefab_surface_present() != present {
            d.push(("component/surface_present".into(), yaml(present)));
        }
    }
}

mod graph_slots;
pub(crate) use graph_slots::restore_prefab_graph_order;
use graph_slots::{graph_field, write_graph_field};

pub(crate) trait ComponentProperties {
    fn component_property(&self, path: &str) -> Option<Value>;
    fn set_component_property(&mut self, path: &str, value: &Value) -> Option<()>;
}

macro_rules! component_properties {
    ($t:ty) => {
        impl ComponentProperties for $t {
            fn component_property(&self, path: &str) -> Option<Value> {
                let path = path.strip_prefix("component/")?;
                if path == "graphs" {
                    return Some(yaml(
                        self.component_metadata.prefab_graphs(&self.behavior_graph),
                    ));
                }
                if path == "surface_present" {
                    return Some(yaml(self.component_metadata.prefab_surface_present()));
                }
                let (family, key) = path.split_once('/')?;
                match family {
                    "graph_add" | "graph_remove" | "graph_set" => {
                        graph_field(&self.component_metadata, &self.behavior_graph, key)
                    }
                    "profile" => Some(yaml(self.component_metadata.profile(&unescape(key)?))),
                    "linked_schema" => {
                        Some(yaml(self.component_metadata.linked_schema(&unescape(key)?)))
                    }
                    "enabled" => Some(yaml(
                        self.component_metadata.prefab_enabled(key.parse().ok()?),
                    )),
                    "interactable" => self.interactable.as_ref()?.field(key),
                    "footsteps" => self.footsteps.as_ref()?.field(key),
                    "surface" => match key.split_once('/') {
                        Some(("name", k)) => {
                            Some(yaml(self.sound_surfaces.by_name.get(&unescape(k)?)))
                        }
                        Some(("index", k)) => {
                            Some(yaml(self.sound_surfaces.by_index.get(&k.parse().ok()?)))
                        }
                        Some(_) => None,
                        None => self.sound_surfaces.field(key),
                    },
                    "parameter" => Some(yaml(self.script_params.get(&unescape(key)?))),
                    "gameplay" => match key.split_once('/') {
                        Some((name, field)) => Some(yaml(
                            self.gameplay.get(&unescape(name)?)?.get(&unescape(field)?),
                        )),
                        None => Some(yaml(self.gameplay.get(&unescape(key)?))),
                    },
                    _ => None,
                }
            }

            fn set_component_property(&mut self, path: &str, v: &Value) -> Option<()> {
                let path = path.strip_prefix("component/")?;
                if path == "graphs" {
                    let graphs = serde_yaml_ng::from_value(v.clone()).ok()?;
                    self.behavior_graph = self.component_metadata.set_prefab_graphs(graphs)?;
                    return Some(());
                }
                if path == "surface_present" {
                    self.component_metadata
                        .prefab_set_surface_present(v.as_bool()?);
                    return Some(());
                }
                let (family, key) = path.split_once('/')?;
                match family {
                    "graph_add" | "graph_remove" | "graph_set" | "graph_restore" => {
                        write_graph_field(
                            &mut self.component_metadata,
                            &mut self.behavior_graph,
                            family,
                            key,
                            v,
                        )
                    }
                    "profile" => {
                        let profile = serde_yaml_ng::from_value(v.clone()).ok()?;
                        self.component_metadata
                            .set_profile(&unescape(key)?, profile);
                        Some(())
                    }
                    "linked_schema" => {
                        let linked_schema = serde_yaml_ng::from_value(v.clone()).ok()?;
                        self.component_metadata
                            .set_linked_schema(&unescape(key)?, linked_schema);
                        Some(())
                    }
                    "enabled" => {
                        self.component_metadata
                            .prefab_set_enabled(key.parse().ok()?, v.as_bool()?);
                        Some(())
                    }
                    "interactable" => self.interactable.as_mut()?.set(key, v),
                    "footsteps" => self.footsteps.as_mut()?.set(key, v),
                    "surface" => match key.split_once('/') {
                        Some(("name", k)) => {
                            set_entry(&mut self.sound_surfaces.by_name, unescape(k)?, v)
                        }
                        Some(("index", k)) => {
                            set_entry(&mut self.sound_surfaces.by_index, k.parse().ok()?, v)
                        }
                        Some(_) => None,
                        None => self.sound_surfaces.set(key, v),
                    },
                    "parameter" => set_entry(&mut self.script_params, unescape(key)?, v),
                    "gameplay" => match key.split_once('/') {
                        Some((name, field)) => set_entry(
                            self.gameplay.get_mut(&unescape(name)?)?,
                            unescape(field)?,
                            v,
                        ),
                        None => set_entry(&mut self.gameplay, unescape(key)?, v),
                    },
                    _ => None,
                }
            }
        }
    };
}
component_properties!(SceneObject);
component_properties!(WorldObject);
