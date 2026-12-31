//! Incremental lifecycle for authored components; no per-frame world traversal.
use super::*;
use crate::scene::ComponentGraphSlot;
use std::collections::{BTreeMap, HashSet};

pub(super) fn missing_component_graph_uid(path: &str) -> u64 {
    if let Some(r) = crate::scene::missing_behavior_ref(path) {
        return r.uid;
    }
    let rel = graph_rel_key(path);
    crate::asset_ids::read_meta(&crate::gltf::resolve_asset_path(path))
        .map(|m| m.uid)
        .unwrap_or_else(|| crate::scene::object_components::component_name_id(&rel).max(1))
}
pub(super) fn load_component_graph_asset(
    path: &str,
) -> Result<(u64, crate::behavior_graph::BehaviorGraph), String> {
    if crate::scene::missing_behavior_ref(path).is_some() {
        return Err(format!("неразрешённая ссылка {path}"));
    }
    crate::behavior_graph::load_asset(path)
}
#[derive(Default)]
pub(super) struct InteractionRanges {
    owners: BTreeMap<u64, u32>,
    counts: BTreeMap<u32, usize>,
}
impl InteractionRanges {
    pub(super) fn update(&mut self, owner: u64, range: f32) {
        let new = (range.is_finite() && range > 0.).then(|| range.to_bits());
        if self.owners.get(&owner).copied() == new {
            return;
        }
        if let Some(old) = self.owners.remove(&owner) {
            if let Some(n) = self.counts.get_mut(&old) {
                *n -= 1;
                if *n == 0 {
                    self.counts.remove(&old);
                }
            }
        }
        if let Some(value) = new {
            self.owners.insert(owner, value);
            *self.counts.entry(value).or_default() += 1;
        }
    }
    pub(super) fn max(&self) -> f32 {
        self.counts
            .last_key_value()
            .map_or(0., |(&bits, _)| f32::from_bits(bits))
    }
}
impl World {
    /// Resolve file data without dropping a missing reference from the owner.
    pub fn resolve_component_graph(&mut self, path: &str) -> u64 {
        let rel = graph_rel_key(path);
        if let Some(uid) = self
            .behavior_uid_of(&rel)
            .filter(|u| self.behavior_graphs.contains_key(u))
        {
            return uid;
        }
        match load_component_graph_asset(path) {
            Ok((uid, graph)) => {
                if let Err(e) = self.install_component_graph_asset(uid, graph, path) {
                    log::warn!("{e}");
                }
                uid
            }
            Err(_) => {
                let uid = missing_component_graph_uid(path);
                self.behavior_graph_paths.entry(uid).or_insert(rel);
                uid
            }
        }
    }

    /// Handle editor changes only for already-referenced graphs. A file with a
    /// new UID at the same path must not hijack the old component assignment.
    pub(super) fn reimport_component_graph(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Result<(), String> {
        let path =
            crate::asset_ids::checked_index_path(root, rel).ok_or("Недопустимый путь .geb")?;
        let key = graph_rel_key(rel);
        let canonical = crate::asset_ids::read_meta(&path).map(|m| m.uid);
        let synthetic = crate::scene::object_components::component_name_id(&key).max(1);
        let matching = self.component_graphs_at_path(&key);
        let provisional = matching.iter().any(|&u| {
            u == synthetic
                && !self.behavior_graphs.contains_key(&u)
                && self.behavior_graph_paths.get(&u) == Some(&key)
        });
        let wanted =
            canonical.is_some_and(|u| self.behavior_graph_paths.contains_key(&u)) || provisional;
        for &u in &matching {
            if Some(u) != canonical && !(u == synthetic && provisional) {
                self.suspend_component_graph(u, &key);
            }
        }
        if !wanted {
            return Ok(());
        }
        let loaded = std::fs::read_to_string(&path)
            .map_err(|e| format!("{rel}: {e}"))
            .and_then(|text| {
                crate::behavior_graph::load_geb_str(&text).map_err(|e| format!("{rel}: {e}"))
            });
        let graph = match loaded {
            Ok(g) => g,
            Err(e) => {
                if let Some(u) = canonical.filter(|u| self.behavior_graph_paths.contains_key(u)) {
                    self.suspend_component_graph(u, &key);
                }
                return Err(e);
            }
        };
        let uid = canonical
            .or_else(|| {
                crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::BehaviorGraph)
            })
            .ok_or_else(|| format!("{rel}: не удалось получить UID графа"))?;
        self.install_component_graph_asset(uid, graph, &key)
    }
    pub(super) fn reload_component_graphs_after_rescan(&mut self, root: &std::path::Path) {
        let known: Vec<_> = self
            .behavior_graph_paths
            .iter()
            .map(|(&uid, key)| {
                let fallback =
                    crate::scene::missing_behavior_ref(key).map_or_else(|| key.clone(), |r| r.path);
                (
                    uid,
                    self.assets
                        .path_of(uid)
                        .map(str::to_owned)
                        .unwrap_or(fallback),
                )
            })
            .collect();
        for (uid, rel) in known {
            if rel.is_empty() {
                continue;
            }
            // Synthetic/live test or externally mounted non-project graphs are not owned by this watcher.
            let Some(disk) = crate::asset_ids::checked_index_path(root, &rel) else {
                continue;
            };
            if disk.is_file() {
                if let Err(e) = self.reimport_component_graph(root, &rel) {
                    log::warn!("{e}");
                }
            } else {
                self.suspend_component_graph(uid, &rel);
            }
        }
    }
    fn component_graphs_at_path(&self, key: &str) -> Vec<u64> {
        self.behavior_graph_paths
            .iter()
            .filter_map(|(&uid, p)| {
                let same = crate::scene::missing_behavior_ref(p)
                    .map_or_else(|| p == key, |r| graph_rel_key(&r.path) == key);
                same.then_some(uid)
            })
            .collect()
    }
    pub(super) fn component_graph_asset_locked(&self, uid: u64) -> bool {
        self.simulation_session.as_ref().is_some_and(|session| {
            session.uses_suspended_behavior_asset(uid)
                || self.instances.iter().any(|o| {
                    (o.behavior_graph.contains(&uid) || self.has_linked_graph(o,uid))
                        && self.simulation_behavior_assignment_locked(o.id)
                })
        })
    }
    fn suspend_component_graph(&mut self, uid: u64, key: &str) {
        if self.component_graph_asset_locked(uid) {
            log::warn!("Behavior Graph {uid}: изменение файла отклонено во время перехода/приостановки A-Life; повторите реимпорт после Attach");
            return;
        }
        let was_loaded = self.behavior_graphs.remove(&uid).is_some();
        if was_loaded || uid != crate::scene::object_components::component_name_id(key).max(1) {
            self.behavior_graph_paths
                .insert(uid, format!("@missing-geb:{uid:016x}:{key}"));
        }
        self.bg_plans.remove(&uid);
        self.play_bg.retain(|p| p.graph_uid != uid);
    }
    pub(super) fn on_component_graph_removed(&mut self, rel: &str) {
        let key = graph_rel_key(rel);
        for uid in self.component_graphs_at_path(&key) {
            self.suspend_component_graph(uid, &key);
        }
    }
    pub(super) fn install_component_graph_asset(
        &mut self,
        uid: u64,
        graph: crate::behavior_graph::BehaviorGraph,
        path: &str,
    ) -> Result<(), String> {
        if self.behavior_graphs.get(&uid) != Some(&graph) && self.component_graph_asset_locked(uid)
        {
            return Err(format!("{path}: изменение графа отклонено во время перехода/приостановки A-Life; повторите реимпорт после Attach"));
        }
        let key = graph_rel_key(path);
        let orphan = self.behavior_graph_paths.iter().find_map(|(&k, v)| {
            (k != uid
                && k == crate::scene::object_components::component_name_id(&key).max(1)
                && *v == key
                && !self.behavior_graphs.contains_key(&k))
            .then_some(k)
        });
        let changed = self.behavior_graphs.get(&uid) != Some(&graph);
        self.behavior_graph_paths.insert(uid, key);
        self.behavior_graphs.insert(uid, graph);
        if changed {
            self.bg_plans.remove(&uid);
        }
        if let Some(old) = orphan {
            self.behavior_graph_paths.remove(&old);
            for o in &mut self.instances {
                o.rebind_component_graph(old, uid);
            }
        }
        if changed && self.playing {
            let owners: Vec<_> = self
                .instances
                .iter()
                .filter(|o| o.behavior_graph.contains(&uid) || self.has_linked_graph(o,uid))
                .map(|o| o.id)
                .collect();
            let set: HashSet<_> = owners.iter().copied().collect();
            self.play_bg
                .retain(|p| p.graph_uid != uid || !set.contains(&p.entity));
            for owner in owners {
                self.sync_object_components(owner);
            }
            // These legacy scene nodes use the existing zero-slot scheduler.
            // Refresh affected entries in place so unrelated graph order/state survives.
            let generic: Vec<_> = self
                .cameras
                .iter()
                .map(|o| (o.id, &o.behavior_graph, &o.script_params))
                .chain(
                    self.groups
                        .iter()
                        .map(|o| (o.id, &o.behavior_graph, &o.script_params)),
                )
                .chain(
                    self.lights
                        .iter()
                        .map(|o| (o.id, &o.behavior_graph, &o.script_params)),
                )
                .filter_map(|(id, uids, params)| {
                    let n = uids.iter().filter(|&&u| u == uid).count();
                    (n > 0).then(|| (id, n, params.clone()))
                })
                .collect();
            for (id, n, params) in generic {
                let Some(plan) = self.bg_plan(uid) else {
                    self.play_bg
                        .retain(|p| p.entity != id || p.graph_uid != uid);
                    continue;
                };
                let mut live = 0;
                for bg in &mut self.play_bg {
                    if bg.entity != id || bg.graph_uid != uid {
                        continue;
                    }
                    bg.rt = crate::behavior_graph::BgRuntime::from_graph_with(&plan.graph, &params);
                    bg.plan = plan.clone();
                    bg.tick_accum = 0.;
                    bg.pending_events.clear();
                    bg.skipped_frame = false;
                    live += 1;
                }
                for _ in live..n {
                    self.start_component_graph(id, uid, 0, &params);
                }
            }
        }
        Ok(())
    }

    pub(super) fn start_component_graph(
        &mut self,
        entity: u64,
        uid: u64,
        component_id: u64,
        params: &BTreeMap<String, crate::behavior_graph::BgValue>,
    ) -> bool {
        let Some(plan) = self.bg_plan(uid) else {
            return false;
        };
        let Some(graph) = self.behavior_graphs.get(&uid) else {
            return false;
        };
        self.play_bg.push_back(PlayBg {
            entity,
            graph_uid: uid,
            component_id,
            plan,
            rt: crate::behavior_graph::BgRuntime::from_graph_with(graph, params),
            tick_accum: 0.,
            pending_events: Vec::new(),
            skipped_frame: false,
        });
        true
    }
    /// Reconcile one owner on an actual edit. Other owners, and unchanged slots
    /// on this owner, retain variables, pending events, navigation and timers.
    pub fn sync_object_components(&mut self, owner: u64) {
        if !self.playing {
            return;
        }
        let _span = crate::component_cpu::scope(crate::component_cpu::Section::Registry);
        crate::component_cpu::add(crate::component_cpu::Count::Dirty, 1);
        let Some(i) = self.vehicle_object_index(owner) else {
            self.play_bg.retain(|p| p.entity != owner);
            self.component_inputs.remove(&owner);
            self.component_ranges.update(owner, 0.);
            return;
        };
        let o = &self.instances[i];
        self.component_ranges
            .update(owner, o.interactable.as_ref().map_or(0., |c| c.reach()));
        if self.simulation_behavior_assignment_locked(owner) {
            // The LOD subsystem owns the runtime or a queued transition. A
            // non-Behavior edit may update reach, but must never respawn it.
            return;
        }
        if !o.gameplay.is_empty() && self.component_schemas.is_none() {
            self.ensure_component_schemas();
        }
        let o = &self.instances[i];
        let linked = self.linked_assignments(o);
        let mut slots = o.active_graph_slots();
        slots.extend(linked.iter().map(|(slot,_)| *slot));
        self.update_component_inputs(owner,&linked);
        let mut wanted: BTreeMap<_, _> = slots.iter().map(|s| (s.id, s.uid)).collect();
        self.play_bg.retain_mut(|p| {
            if p.entity != owner {
                return true;
            }
            if p.component_id == 0 {
                // Older saves and a resumed A-Life assignment lack slot metadata.
                if let Some((&id, _)) = wanted.iter().find(|(id,u)| **u == p.graph_uid && !crate::scene::object_components::is_schema_slot(**id)) {
                    p.component_id = id;
                }
            }
            if wanted.get(&p.component_id) == Some(&p.graph_uid) {
                wanted.remove(&p.component_id);
                true
            } else {
                false
            }
        });
        if !wanted.is_empty() {
            let params = self.instances[i].script_params.clone();
            for &ComponentGraphSlot { id, uid } in &slots {
                let values = linked.iter().find(|(slot,_)| slot.id==id).map_or(&params,|(_,values)|values);
                if wanted.contains_key(&id) && !self.start_component_graph(owner, uid, id, values) {
                    crate::component_cpu::add(crate::component_cpu::Count::Missing, 1);
                }
            }
        }
        // Exposed variables resolve in authoring order, even after an earlier
        // slot was re-enabled. Only move this owner's already-live runtimes.
        if slots.len() > 1 {
            let positions: Vec<_> = self
                .play_bg
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (p.entity == owner).then_some(i))
                .collect();
            let mut locations: BTreeMap<_, _> = positions
                .iter()
                .map(|&i| (self.play_bg[i].component_id, i))
                .collect();
            let mut targets = positions.into_iter();
            for s in slots {
                let Some(&from) = locations.get(&s.id) else {
                    continue;
                };
                let Some(to) = targets.next() else { break };
                if from != to {
                    let displaced = self.play_bg[to].component_id;
                    self.play_bg.swap(from, to);
                    locations.insert(displaced, from);
                    locations.insert(s.id, to);
                }
            }
        }
    }
    pub(super) fn rebuild_component_ranges(&mut self) {
        self.component_ranges = Default::default();
        for o in &self.instances {
            if let Some(c) = &o.interactable {
                self.component_ranges.update(o.id, c.reach());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_duplicate_graph_reenable_restores_order_and_preserves_surviving_runtime() {
        let mut w = World::from_scene(&crate::scene::SceneData::demo());
        let uid = 94001011;
        w.behavior_graphs
            .insert(uid, crate::behavior_graph::BehaviorGraph::new("slot"));
        let owner = w.instances[0].id;
        w.instances[0].behavior_graph = vec![uid, uid];
        let slots = w.instances[0].active_graph_slots();
        let key = crate::scene::ComponentKey {
            owner_id: owner,
            local_id: slots[0].id,
        };
        w.start_play();
        let ids = |world: &World| {
            world
                .play_bg
                .iter()
                .filter(|p| p.entity == owner)
                .map(|p| p.component_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&w), [slots[0].id, slots[1].id]);
        w.play_bg
            .iter_mut()
            .find(|p| p.entity == owner && p.component_id == slots[1].id)
            .unwrap()
            .tick_accum = 1.25;
        assert!(w.instances[0].set_component_enabled(key, false));
        w.sync_object_components(owner);
        assert_eq!(ids(&w), [slots[1].id]);
        assert!(w.instances[0].set_component_enabled(key, true));
        w.sync_object_components(owner);
        w.sync_object_components(owner);
        assert_eq!(ids(&w), [slots[0].id, slots[1].id]);
        assert_eq!(
            w.play_bg
                .iter()
                .find(|p| p.entity == owner && p.component_id == slots[1].id)
                .unwrap()
                .tick_accum,
            1.25
        );
        assert!(w.instances[0].remove_component(key));
        w.sync_object_components(owner);
        assert_eq!(ids(&w), [slots[1].id]);
        w.stop_play();
        assert!(w.play_bg.is_empty());
    }
    #[test]
    fn component_graph_disable_undo_redo_updates_live_scheduler() {
        use crate::editor::undo::{apply_command, Command};
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let uid = 94001012;
        world
            .behavior_graphs
            .insert(uid, crate::behavior_graph::BehaviorGraph::new("undo"));
        world.instances[0].behavior_graph = vec![uid];
        world.start_play();
        let before = world.instances[0].clone();
        let owner = before.id;
        let mut after = before.clone();
        let key = crate::scene::ComponentKey {
            owner_id: owner,
            local_id: after.active_graph_slots()[0].id,
        };
        assert!(after.set_component_enabled(key, false));
        let cmd = Command::Edit {
            idx: 0,
            before,
            after,
        };
        for undo in [false, true, false] {
            apply_command(&mut world, &cmd, undo).unwrap();
            assert_eq!(world.has_behavior(owner), undo);
        }
        world.stop_play();
    }
    #[test]
    fn component_watcher_delete_wrong_uid_restore_and_reload() {
        use crate::behavior_graph::BehaviorGraph;
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };
        let tag = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp =
            std::env::temp_dir().join(format!("graphon-geb-reload-{}-{tag}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let rel = "door.geb";
        let file = temp.join(rel);
        let write = |name: &str| {
            fs::write(&file, BehaviorGraph::new(name).to_geb_string().unwrap()).unwrap()
        };
        write("one");
        let uid =
            crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::BehaviorGraph).unwrap();
        let meta = crate::asset_ids::meta_path_of(&file);
        let saved_meta = fs::read(&meta).unwrap();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let owner = world.instances[0].id;
        world.instances[0].behavior_graph = vec![uid, uid];
        let slots = world.instances[0].active_graph_slots();
        world.behavior_graph_paths.insert(uid, rel.into());
        world.reimport_asset_from_watcher(&temp, rel).unwrap();
        world.start_play();
        let ids = |w: &World| {
            w.play_bg
                .iter()
                .filter(|p| p.entity == owner)
                .map(|p| p.component_id)
                .collect::<Vec<_>>()
        };
        let expected = [slots[0].id, slots[1].id];
        assert_eq!(ids(&world), expected);
        fs::remove_file(&file).unwrap();
        world.remove_asset_record_in(&temp, rel);
        assert!(ids(&world).is_empty());
        assert_eq!(world.instances[0].behavior_graph, [uid, uid]);
        let stale = world.behavior_graph_paths[&uid].clone();
        assert_eq!(crate::scene::missing_behavior_ref(&stale).unwrap().uid, uid);
        write("different asset");
        fs::remove_file(&meta).unwrap();
        let different =
            crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::BehaviorGraph).unwrap();
        assert_ne!(different, uid);
        world.reimport_asset_from_watcher(&temp, rel).unwrap();
        assert!(ids(&world).is_empty());
        fs::write(&meta, saved_meta).unwrap();
        write("restored");
        world.reimport_asset_from_watcher(&temp, rel).unwrap();
        assert_eq!(ids(&world), expected);
        world
            .play_bg
            .iter_mut()
            .find(|p| p.entity == owner)
            .unwrap()
            .tick_accum = 1.5;
        world.reimport_asset_from_watcher(&temp, rel).unwrap();
        assert_eq!(
            world
                .play_bg
                .iter()
                .find(|p| p.entity == owner)
                .unwrap()
                .tick_accum,
            1.5
        );
        write("edited");
        world.reimport_asset_from_watcher(&temp, rel).unwrap();
        assert_eq!(ids(&world), expected);
        assert_eq!(
            world
                .play_bg
                .iter()
                .find(|p| p.entity == owner)
                .unwrap()
                .tick_accum,
            0.
        );
        fs::write(&file, "[a:").unwrap();
        assert!(world.reimport_asset_from_watcher(&temp, rel).is_err());
        assert!(ids(&world).is_empty());
        world.stop_play();
        fs::remove_dir_all(temp).unwrap();
    }
    #[test]
    fn component_interaction_ranges_track_duplicate_max_and_removal() {
        let mut ranges = InteractionRanges::default();
        for (owner, range) in [(1, 3.), (2, 7.), (3, 7.)] {
            ranges.update(owner, range);
        }
        ranges.update(2, 0.);
        assert_eq!(ranges.max(), 7.);
        ranges.update(3, 2.);
        assert_eq!(ranges.max(), 3.);
        ranges.update(1, f32::NAN);
        assert_eq!(ranges.max(), 2.);
    }
}

#[cfg(test)]
#[path = "linked_component_tests.rs"]
mod linked_component_tests;
